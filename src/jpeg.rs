//! JPEG encoding on every core: the same file the `image` crate's encoder writes, byte for byte.
//!
//! That encoder (baseline, 4:4:4, the standard Huffman tables) works through the picture one block after
//! another on one core, and was a third of the time a full-size export took. Its blocks only depend on each other
//! through two things: each block's DC value is written as the difference from the block before, and the bits
//! follow on from each other without regard for byte boundaries. So here the picture is cut into bands of block
//! rows that are transformed and entropy-coded at the same time, each into its own run of bits (it works out the
//! DC values of the block before its first for itself), and the runs are then joined bit by bit, which is also
//! when the FF bytes get their stuffing. The arithmetic is the encoder's own, step for step.
//!
//! The forward DCT is a translation of jfdctint.c from the Independent JPEG Group's libjpeg 9a (as the `image`
//! crate's is): this software is based in part on the work of the Independent JPEG Group.

use rayon::prelude::*;

// Tables K.1 to K.6 of the JPEG standard.
#[rustfmt::skip]
const LUMA_Q: [u8; 64] = [
    16, 11, 10, 16,  24,  40,  51,  61,
    12, 12, 14, 19,  26,  58,  60,  55,
    14, 13, 16, 24,  40,  57,  69,  56,
    14, 17, 22, 29,  51,  87,  80,  62,
    18, 22, 37, 56,  68, 109, 103,  77,
    24, 35, 55, 64,  81, 104, 113,  92,
    49, 64, 78, 87, 103, 121, 120, 101,
    72, 92, 95, 98, 112, 100, 103,  99,
];
#[rustfmt::skip]
const CHROMA_Q: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99,
    18, 21, 26, 66, 99, 99, 99, 99,
    24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99,
];
const LUMA_DC_LENGTHS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const CHROMA_DC_LENGTHS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_VALUES: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const LUMA_AC_LENGTHS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7D];
#[rustfmt::skip]
const LUMA_AC_VALUES: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08, 0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2A, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7,
    0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5,
    0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2,
    0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8,
    0xF9, 0xFA,
];
const CHROMA_AC_LENGTHS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
#[rustfmt::skip]
const CHROMA_AC_VALUES: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xA1, 0xB1, 0xC1, 0x09, 0x23, 0x33, 0x52, 0xF0,
    0x15, 0x62, 0x72, 0xD1, 0x0A, 0x16, 0x24, 0x34, 0xE1, 0x25, 0xF1, 0x17, 0x18, 0x19, 0x1A, 0x26,
    0x27, 0x28, 0x29, 0x2A, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4A, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6A, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7A, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8A, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5,
    0xA6, 0xA7, 0xA8, 0xA9, 0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3,
    0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA,
    0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7, 0xF8,
    0xF9, 0xFA,
];
/// Natural position of each coefficient in zigzag order.
#[rustfmt::skip]
const UNZIGZAG: [u8; 64] = [
     0,  1,  8, 16,  9,  2,  3, 10,
    17, 24, 32, 25, 18, 11,  4,  5,
    12, 19, 26, 33, 40, 48, 41, 34,
    27, 20, 13,  6,  7, 14, 21, 28,
    35, 42, 49, 56, 57, 50, 43, 36,
    29, 22, 15, 23, 30, 37, 44, 51,
    58, 59, 52, 45, 38, 31, 39, 46,
    53, 60, 61, 54, 47, 55, 62, 63,
];

/// The code of each symbol, as (code, length in bits): annex C of the standard (figures C.1 and C.2).
const fn huffman(lengths: &[u8; 16], values: &[u8]) -> [(u32, u32); 256] {
    let mut out = [(0u32, 0u32); 256];
    let (mut code, mut k, mut i) = (0u32, 0, 0);
    while i < 16 {
        let mut j = 0;
        while j < lengths[i] {
            out[values[k] as usize] = (code, i as u32 + 1);
            code += 1;
            k += 1;
            j += 1;
        }
        code <<= 1;
        i += 1;
    }
    out
}

static LUMA_DC: [(u32, u32); 256] = huffman(&LUMA_DC_LENGTHS, &DC_VALUES);
static LUMA_AC: [(u32, u32); 256] = huffman(&LUMA_AC_LENGTHS, &LUMA_AC_VALUES);
static CHROMA_DC: [(u32, u32); 256] = huffman(&CHROMA_DC_LENGTHS, &DC_VALUES);
static CHROMA_AC: [(u32, u32); 256] = huffman(&CHROMA_AC_LENGTHS, &CHROMA_AC_VALUES);

/// A run of bits, most significant first, with no byte stuffing yet.
#[derive(Default)]
struct Bits {
    /// The bytes so far are `bytes[..at]`; the rest is room to write into.
    bytes: Vec<u8>,
    at: usize,
    acc: u64,
    /// Bits waiting in `acc` (its low end), fewer than 32 between calls.
    n: u32,
}

impl Bits {
    /// Room for `more` bytes, so that the `put`s of one block needn't each ask.
    #[inline(always)]
    fn room(&mut self, more: usize) {
        if self.bytes.len() - self.at < more {
            self.bytes.resize(self.bytes.len() * 2 + more + 4096, 0);
        }
    }

    #[inline(always)]
    fn put(&mut self, bits: u32, n: u32) {
        debug_assert!(n <= 32 && (n == 32 || bits >> n == 0));
        self.acc = (self.acc << n) | bits as u64;
        self.n += n;
        if self.n >= 32 {
            self.n -= 32;
            self.bytes[self.at..self.at + 4].copy_from_slice(&((self.acc >> self.n) as u32).to_be_bytes());
            self.at += 4;
        }
    }

    /// The bytes (the last one filled up with zero bits) and how many bits there are.
    fn finish(mut self) -> (Vec<u8>, usize) {
        let len = self.at * 8 + self.n as usize;
        self.bytes.truncate(self.at);
        while self.n >= 8 {
            self.n -= 8;
            self.bytes.push((self.acc >> self.n) as u8);
        }
        if self.n > 0 {
            self.bytes.push(((self.acc << (8 - self.n)) & 0xFF) as u8);
        }
        (self.bytes, len)
    }
}

/// The forward DCT of one 8 × 8 block (`s` holds its rows, `stride` apart), results scaled up by 8.
#[inline(always)]
fn fdct(s: &[u8], stride: usize, c: &mut [i32; 64]) {
    const CONST_BITS: i32 = 13;
    const PASS1_BITS: i32 = 2;
    const FIX_0_298631336: i32 = 2446;
    const FIX_0_390180644: i32 = 3196;
    const FIX_0_541196100: i32 = 4433;
    const FIX_0_765366865: i32 = 6270;
    const FIX_0_899976223: i32 = 7373;
    const FIX_1_175875602: i32 = 9633;
    const FIX_1_501321110: i32 = 12_299;
    const FIX_1_847759065: i32 = 15_137;
    const FIX_1_961570560: i32 = 16_069;
    const FIX_2_053119869: i32 = 16_819;
    const FIX_2_562915447: i32 = 20_995;
    const FIX_3_072711026: i32 = 25_172;
    // Pass 1: rows.
    for y in 0..8 {
        let r: &[u8; 8] = s[y * stride..y * stride + 8].try_into().unwrap();
        let r = r.map(i32::from);
        let y0 = y * 8;
        let (t0, t1, t2, t3) = (r[0] + r[7], r[1] + r[6], r[2] + r[5], r[3] + r[4]);
        let (t10, t12, t11, t13) = (t0 + t3, t0 - t3, t1 + t2, t1 - t2);
        let (t0, t1, t2, t3) = (r[0] - r[7], r[1] - r[6], r[2] - r[5], r[3] - r[4]);
        c[y0] = (t10 + t11 - 8 * 128) << PASS1_BITS;
        c[y0 + 4] = (t10 - t11) << PASS1_BITS;
        let z1 = (t12 + t13) * FIX_0_541196100 + (1 << (CONST_BITS - PASS1_BITS - 1));
        c[y0 + 2] = (z1 + t12 * FIX_0_765366865) >> (CONST_BITS - PASS1_BITS);
        c[y0 + 6] = (z1 - t13 * FIX_1_847759065) >> (CONST_BITS - PASS1_BITS);
        let (t12, t13) = (t0 + t2, t1 + t3);
        let z1 = (t12 + t13) * FIX_1_175875602 + (1 << (CONST_BITS - PASS1_BITS - 1));
        let (t12, t13) = (t12 * (-FIX_0_390180644) + z1, t13 * (-FIX_1_961570560) + z1);
        let z1 = (t0 + t3) * (-FIX_0_899976223);
        let (t0, t3) = (t0 * FIX_1_501321110 + (z1 + t12), t3 * FIX_0_298631336 + (z1 + t13));
        let z1 = (t1 + t2) * (-FIX_2_562915447);
        let (t1, t2) = (t1 * FIX_3_072711026 + (z1 + t13), t2 * FIX_2_053119869 + (z1 + t12));
        c[y0 + 1] = t0 >> (CONST_BITS - PASS1_BITS);
        c[y0 + 3] = t1 >> (CONST_BITS - PASS1_BITS);
        c[y0 + 5] = t2 >> (CONST_BITS - PASS1_BITS);
        c[y0 + 7] = t3 >> (CONST_BITS - PASS1_BITS);
    }
    // Pass 2: columns.
    for x in 0..8 {
        let (t0, t1, t2, t3) = (c[x] + c[x + 56], c[x + 8] + c[x + 48], c[x + 16] + c[x + 40], c[x + 24] + c[x + 32]);
        let (t10, t12, t11, t13) = (t0 + t3 + (1 << (PASS1_BITS - 1)), t0 - t3, t1 + t2, t1 - t2);
        let (t0, t1, t2, t3) = (c[x] - c[x + 56], c[x + 8] - c[x + 48], c[x + 16] - c[x + 40], c[x + 24] - c[x + 32]);
        c[x] = (t10 + t11) >> PASS1_BITS;
        c[x + 32] = (t10 - t11) >> PASS1_BITS;
        let z1 = (t12 + t13) * FIX_0_541196100 + (1 << (CONST_BITS + PASS1_BITS - 1));
        c[x + 16] = (z1 + t12 * FIX_0_765366865) >> (CONST_BITS + PASS1_BITS);
        c[x + 48] = (z1 - t13 * FIX_1_847759065) >> (CONST_BITS + PASS1_BITS);
        let (t12, t13) = (t0 + t2, t1 + t3);
        // The rounding term of pass 1 here too: it is what the encoder being matched adds.
        let z1 = (t12 + t13) * FIX_1_175875602 + (1 << (CONST_BITS - PASS1_BITS - 1));
        let (t12, t13) = (t12 * (-FIX_0_390180644) + z1, t13 * (-FIX_1_961570560) + z1);
        let z1 = (t0 + t3) * (-FIX_0_899976223);
        let (t0, t3) = (t0 * FIX_1_501321110 + (z1 + t12), t3 * FIX_0_298631336 + (z1 + t13));
        let z1 = (t1 + t2) * (-FIX_2_562915447);
        let (t1, t2) = (t1 * FIX_3_072711026 + (z1 + t13), t2 * FIX_2_053119869 + (z1 + t12));
        c[x + 8] = t0 >> (CONST_BITS + PASS1_BITS);
        c[x + 24] = t1 >> (CONST_BITS + PASS1_BITS);
        c[x + 40] = t2 >> (CONST_BITS + PASS1_BITS);
        c[x + 56] = t3 >> (CONST_BITS + PASS1_BITS);
    }
}

/// A quantization table in the two forms `quantize` reads: each entry `q`, and 1 / (2 q).
struct Quant {
    q: [i32; 64],
    half_recip: [f32; 64],
}

impl Quant {
    fn new(t: &[u8; 64]) -> Quant {
        Quant { q: t.map(i32::from), half_recip: t.map(|v| 1.0 / (2.0 * f32::from(v))) }
    }
}

/// `((c / 8) as f32 / q).round() as i32` for every coefficient, the way the encoder being matched quantizes,
/// without its division and its call into libm (plain x86-64 has no instruction for `round`), and whether each
/// result is something other than zero.
///
/// With n = c / 8, that is n / q rounded half away from zero: the sign of n on ⌊(2|n| + q) / 2q⌋. The whole
/// number m = 2|n| + q is divided by d = 2q as ⌊(m + ½) · (1/d)⌋ in floats: (m + ½) / d is never nearer than
/// 1/2d to a whole number, and the float product is off by less than that for m below four million (a
/// coefficient of 8-bit pixels stays below nine thousand). `rounding_is_round` checks every value.
#[inline(always)]
fn quantize(c: &mut [i32; 64], t: &Quant, not_zero: &mut [u8; 64]) {
    for i in 0..64 {
        let n = c[i] / 8;
        let sign = n >> 31;
        let m = ((n ^ sign) - sign) * 2 + t.q[i];
        // SAFETY: m is at most 2^29 + 255 and the factor at most a half, so the product is in range, and it is
        // never NaN.
        let r = unsafe { ((m as f32 + 0.5) * t.half_recip[i]).to_int_unchecked::<i32>() };
        c[i] = (r ^ sign) - sign;
        not_zero[i] = (r != 0) as u8;
    }
}

/// Where each coefficient sits in zigzag order: for each byte `b` of the picture of which coefficients are not
/// zero (natural order, coefficient 8k + t in bit t of byte k), `ZIGZAG_BITS[k][b]` has bit z - 1 set for every
/// zigzag position z those coefficients have. The DC (position 0) has no bit.
static ZIGZAG_BITS: [[u64; 256]; 8] = {
    let mut place = [0u8; 64];
    let mut z = 0;
    while z < 64 {
        place[UNZIGZAG[z] as usize] = z as u8;
        z += 1;
    }
    let mut t = [[0u64; 256]; 8];
    let mut k = 0;
    while k < 8 {
        let mut b = 0;
        while b < 256 {
            let mut bit = 0;
            while bit < 8 {
                let z = place[k * 8 + bit];
                if b >> bit & 1 == 1 && z > 0 {
                    t[k][b] |= 1 << (z - 1);
                }
                bit += 1;
            }
            b += 1;
        }
        k += 1;
    }
    t
};

/// How a coefficient is written: its size in bits and the bits themselves.
#[inline(always)]
fn coefficient(v: i32) -> (u32, u32) {
    let size = 32 - v.unsigned_abs().leading_zeros();
    let mask = (1u32 << size) - 1;
    (size, (if v < 0 { v - 1 } else { v }) as u32 & mask)
}

/// One quantized block (natural order): its DC as the difference from `pred`, then the AC values in zigzag
/// order as (run of zeros, value) pairs.
#[inline(always)]
fn write_block(out: &mut Bits, c: &[i32; 64], not_zero: &[u8; 64], pred: &mut i32, dc: &[(u32, u32); 256], ac: &[(u32, u32); 256]) {
    // At most 64 values of 27 bits each, and 3 marks of 11 bits for runs of 16 zeros.
    out.room(256);
    let (size, bits) = coefficient(c[0] - *pred);
    *pred = c[0];
    let (code, len) = dc[size as usize];
    out.put((code << size) | bits, len + size);
    // Which of the 63 AC values are not zero, in zigzag order (bit z - 1 for position z): eight flags at a time
    // gathered into a byte (the multiply moves flag t to bit 56 + t), then moved to their zigzag places.
    let mut left = 0u64;
    for k in 0..8 {
        let flags = u64::from_le_bytes(not_zero[k * 8..k * 8 + 8].try_into().unwrap());
        left |= ZIGZAG_BITS[k][(flags.wrapping_mul(0x0102_0408_1020_4080) >> 56) as usize];
    }
    let last_is_zero = left >> 62 == 0;
    let mut z = 1;
    while left != 0 {
        let mut run = left.trailing_zeros();
        z += run as usize;
        left = left >> run >> 1;
        while run > 15 {
            out.put(ac[0xF0].0, ac[0xF0].1);
            run -= 16;
        }
        let (size, bits) = coefficient(c[UNZIGZAG[z] as usize]);
        let (code, len) = ac[((run << 4) | size) as usize];
        out.put((code << size) | bits, len + size);
        z += 1;
    }
    if last_is_zero {
        out.put(ac[0].0, ac[0].1);
    }
}

/// JPEG's RGB to YCbCr (BT.601 full range), in the encoder's fixed point.
#[inline(always)]
fn ycbcr(r: i32, g: i32, b: i32) -> (u8, u8, u8) {
    const BIAS: i32 = (128 << 16) + ((1 << 15) - 1);
    let y = (19595 * r + 38469 * g + 7471 * b + ((1 << 15) - 1)) >> 16;
    let cb = (-11059 * r - 21709 * g + 32768 * b + BIAS) >> 16;
    let cr = (32768 * r - 27439 * g - 5329 * b + BIAS) >> 16;
    (y as u8, cb as u8, cr as u8)
}

/// Set by the tests to try the build for any processor on one that has AVX2.
static PLAIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct Job<'a> {
    px: &'a [u8],
    w: usize,
    h: usize,
    /// Channels in `px`: 3 (RGB) or 1 (grey).
    ch: usize,
    /// Quantization tables for luma and chroma, in natural order.
    q: [Quant; 2],
}

impl Job<'_> {
    /// The 8 pixel rows of block row `by` as planes `8 * blocks` wide, edge pixels repeated past the picture.
    #[inline(always)]
    fn planes(&self, by: usize, planes: &mut [Vec<u8>; 3]) {
        let wide = self.w.div_ceil(8) * 8;
        for r in 0..8 {
            let y = (by * 8 + r).min(self.h - 1);
            let src = &self.px[y * self.w * self.ch..][..self.w * self.ch];
            let at = r * wide;
            if self.ch == 1 {
                planes[0][at..at + self.w].copy_from_slice(src);
            } else {
                let [yp, bp, rp] = &mut *planes;
                let (yp, bp, rp) = (&mut yp[at..at + self.w], &mut bp[at..at + self.w], &mut rp[at..at + self.w]);
                for (x, p) in src.as_chunks::<3>().0.iter().enumerate() {
                    (yp[x], bp[x], rp[x]) = ycbcr(p[0] as i32, p[1] as i32, p[2] as i32);
                }
            }
            for p in planes.iter_mut().take(self.ch) {
                let last = p[at + self.w - 1];
                p[at + self.w..at + wide].fill(last);
            }
        }
    }

    /// The quantized DC of each component for the last block of block row `by`.
    fn last_dc(&self, by: usize) -> [i32; 3] {
        let mut dc = [0; 3];
        let x = (self.w.div_ceil(8) - 1) * 8;
        let mut block = [[0u8; 64]; 3];
        for r in 0..8 {
            let y = (by * 8 + r).min(self.h - 1);
            for k in 0..8 {
                let p = &self.px[(y * self.w + (x + k).min(self.w - 1)) * self.ch..];
                if self.ch == 1 {
                    block[0][r * 8 + k] = p[0];
                } else {
                    (block[0][r * 8 + k], block[1][r * 8 + k], block[2][r * 8 + k]) = ycbcr(p[0] as i32, p[1] as i32, p[2] as i32);
                }
            }
        }
        let (mut c, mut nz) = ([0i32; 64], [0u8; 64]);
        for k in 0..self.ch {
            fdct(&block[k], 8, &mut c);
            quantize(&mut c, &self.q[k.min(1)], &mut nz);
            dc[k] = c[0];
        }
        dc
    }

    /// Block rows `rows`, entropy-coded: the bytes and the number of bits. The same steps whichever way it is
    /// compiled: with AVX2 (where the processor has it) the whole-number arithmetic runs eight values at a time
    /// and the bit counts are single instructions.
    fn band(&self, rows: std::ops::Range<usize>) -> (Vec<u8>, usize) {
        #[cfg(target_arch = "x86_64")]
        {
            #[target_feature(enable = "avx2,bmi1,bmi2,lzcnt")]
            fn with_avx2(job: &Job, rows: std::ops::Range<usize>) -> (Vec<u8>, usize) {
                job.band_plain(rows)
            }
            if !PLAIN.load(std::sync::atomic::Ordering::Relaxed) && is_x86_feature_detected!("avx2") && is_x86_feature_detected!("bmi1") && is_x86_feature_detected!("bmi2") && is_x86_feature_detected!("lzcnt") {
                // SAFETY: the processor has the features this was compiled for.
                return unsafe { with_avx2(self, rows) };
            }
        }
        self.band_plain(rows)
    }

    #[inline(always)]
    fn band_plain(&self, rows: std::ops::Range<usize>) -> (Vec<u8>, usize) {
        let blocks = self.w.div_ceil(8);
        let wide = blocks * 8;
        let mut planes = [vec![0u8; wide * 8], vec![0u8; if self.ch == 3 { wide * 8 } else { 0 }], vec![0u8; if self.ch == 3 { wide * 8 } else { 0 }]];
        let mut pred = if rows.start == 0 { [0; 3] } else { self.last_dc(rows.start - 1) };
        let mut out = Bits::default();
        // About what a detailed photo takes at high quality; it grows when that is not enough.
        out.room(rows.len() * blocks * 24 * self.ch);
        let (mut c, mut nz) = ([0i32; 64], [0u8; 64]);
        for by in rows {
            self.planes(by, &mut planes);
            for bx in 0..blocks {
                for k in 0..self.ch {
                    fdct(&planes[k][bx * 8..], wide, &mut c);
                    quantize(&mut c, &self.q[k.min(1)], &mut nz);
                    let (dc, ac) = if k == 0 { (&LUMA_DC, &LUMA_AC) } else { (&CHROMA_DC, &CHROMA_AC) };
                    write_block(&mut out, &c, &nz, &mut pred[k], dc, ac);
                }
            }
        }
        out.finish()
    }
}

/// The first `n` (at most 7) bits of the bands from `i` on, in the high end of a byte; past the last band the
/// bits are ones, which is how the last byte of the data is filled up.
fn next_bits(bands: &[(Vec<u8>, usize)], mut i: usize, n: usize) -> u8 {
    let (mut out, mut got) = (0u8, 0);
    while got < n {
        match bands.get(i) {
            Some((bytes, len)) => {
                for k in 0..(*len).min(n - got) {
                    out |= ((bytes[k / 8] >> (7 - k % 8)) & 1) << (7 - got);
                    got += 1;
                }
                i += 1;
            }
            None => {
                out |= 0xFF >> got;
                got = n;
            }
        }
    }
    out & !(0xFFu16 >> n) as u8
}

/// A baseline JPEG of 8-bit pixels (`ch` = 3 for RGB, 1 for grey), the same bytes as the `image` crate's
/// `JpegEncoder` at this quality (and pixel density, when `dpi` is given).
pub fn encode(px: &[u8], w: u32, h: u32, ch: usize, quality: u8, dpi: Option<u16>) -> Result<Vec<u8>, String> {
    encode_in_bands(px, w, h, ch, quality, dpi, 8)
}

/// `encode`, with the number of block rows coded together as one band.
fn encode_in_bands(px: &[u8], w: u32, h: u32, ch: usize, quality: u8, dpi: Option<u16>, band: usize) -> Result<Vec<u8>, String> {
    if w == 0 || h == 0 || w > 65_535 || h > 65_535 {
        return Err(format!("Invalid image size ({w} x {h}) to encode as JPEG: width and height must be >= 1 and <= 65535"));
    }
    assert!((ch == 1 || ch == 3) && px.len() == w as usize * h as usize * ch, "pixels don't match the size");
    // The standard tables, scaled for the quality the way libjpeg does it.
    let scale = quality.clamp(1, 100) as u32;
    let scale = if scale < 50 { 5000 / scale } else { 200 - scale * 2 };
    let tables = [LUMA_Q, CHROMA_Q].map(|t| t.map(|v| ((v as u32 * scale + 50) / 100).clamp(1, 255) as u8));
    let job = Job { px, w: w as usize, h: h as usize, ch, q: [Quant::new(&tables[0]), Quant::new(&tables[1])] };

    // Each band of block rows into its own run of bits.
    let rows = job.h.div_ceil(8);
    let starts: Vec<usize> = (0..rows).step_by(band.max(1)).collect();
    let mut bands: Vec<(Vec<u8>, usize)> = starts.par_iter().map(|&s| job.band(s..(s + band.max(1)).min(rows))).collect();

    // Joined: band i starts `skip` bits into a byte the band before has to fill, and borrows `lend` bits from
    // the bands after it to fill its own last byte. Then every band's bytes can be made at the same time.
    let mut at = 0usize; // bits before this band
    let mut joins = Vec::with_capacity(bands.len());
    for i in 0..bands.len() {
        let skip = (8 - at % 8) % 8;
        at += bands[i].1;
        let lend = (8 - at % 8) % 8;
        joins.push((skip, lend, next_bits(&bands, i + 1, lend)));
    }
    let pieces: Vec<Vec<u8>> = bands.par_iter_mut().zip(&joins).map(|((bytes, len), &(skip, lend, next))| {
        if *len < skip {
            return vec![]; // all of it went into the byte before
        }
        // The borrowed bits onto the end, so that from `skip` on it is whole bytes.
        if lend > 0 {
            if *len % 8 == 0 {
                bytes.push(0);
            }
            let last = bytes.len() - 1;
            let used = *len % 8;
            bytes[last] |= next >> used;
            if used + lend > 8 {
                bytes.push(next << (8 - used));
            }
        }
        let n = (*len + lend - skip) / 8;
        let mut out = Vec::with_capacity(n + n / 32 + 16);
        for k in 0..n {
            let b = if skip == 0 { bytes[k] } else { (bytes[k] << skip) | (bytes[k + 1] >> (8 - skip)) };
            out.push(b);
            if b == 0xFF {
                out.push(0);
            }
        }
        out
    }).collect();

    let comps = if ch == 3 { 3 } else { 1 };
    let mut out = Vec::with_capacity(700 + pieces.iter().map(Vec::len).sum::<usize>());
    out.extend_from_slice(&[0xFF, 0xD8]);
    let segment = |out: &mut Vec<u8>, marker: u8, body: &[u8]| {
        out.extend_from_slice(&[0xFF, marker]);
        out.extend_from_slice(&(body.len() as u16 + 2).to_be_bytes());
        out.extend_from_slice(body);
    };
    let mut jfif = b"JFIF\0\x01\x02".to_vec();
    let d = dpi.unwrap_or(1);
    jfif.push(dpi.is_some() as u8);
    jfif.extend_from_slice(&[d.to_be_bytes(), d.to_be_bytes(), [0, 0]].concat());
    segment(&mut out, 0xE0, &jfif);
    let mut frame = vec![8];
    frame.extend_from_slice(&(h as u16).to_be_bytes());
    frame.extend_from_slice(&(w as u16).to_be_bytes());
    frame.push(comps);
    for k in 0..comps {
        frame.extend_from_slice(&[k + 1, 0x11, k.min(1)]);
    }
    segment(&mut out, 0xC0, &frame);
    for (i, t) in tables.iter().enumerate().take(if ch == 3 { 2 } else { 1 }) {
        let mut body = vec![i as u8];
        body.extend(UNZIGZAG.iter().map(|&z| t[z as usize]));
        segment(&mut out, 0xDB, &body);
    }
    let all: [(u8, &[u8; 16], &[u8]); 4] = [(0x00, &LUMA_DC_LENGTHS, &DC_VALUES), (0x10, &LUMA_AC_LENGTHS, &LUMA_AC_VALUES), (0x01, &CHROMA_DC_LENGTHS, &DC_VALUES), (0x11, &CHROMA_AC_LENGTHS, &CHROMA_AC_VALUES)];
    for (id, lengths, values) in all.into_iter().take(if ch == 3 { 4 } else { 2 }) {
        segment(&mut out, 0xC4, &[&[id][..], lengths, values].concat());
    }
    let mut scan = vec![comps];
    for k in 0..comps {
        scan.extend_from_slice(&[k + 1, k.min(1) * 0x11]);
    }
    scan.extend_from_slice(&[0, 63, 0]);
    segment(&mut out, 0xDA, &scan);
    for p in &pieces {
        out.extend_from_slice(p);
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::codecs::jpeg::{JpegEncoder, PixelDensity};

    fn theirs(px: &[u8], w: u32, h: u32, ch: usize, quality: u8, dpi: Option<u16>) -> Vec<u8> {
        let mut v = vec![];
        let mut enc = JpegEncoder::new_with_quality(&mut v, quality);
        if let Some(d) = dpi {
            enc.set_pixel_density(PixelDensity::dpi(d));
        }
        enc.encode(px, w, h, if ch == 3 { image::ExtendedColorType::Rgb8 } else { image::ExtendedColorType::L8 }).unwrap();
        v
    }

    /// Pictures that reach every part of the coder: noise (long codes, FF bytes), flat areas (long runs of
    /// zeros, bands of a few bits), smooth ramps, and hard edges.
    fn picture(w: u32, h: u32, ch: usize, kind: u32) -> Vec<u8> {
        let mut s = 0x9E37_79B9u32.wrapping_mul(w * 31 + h * 17 + kind + 1);
        let mut rnd = move || {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            s
        };
        (0..w * h).flat_map(|i| {
            let (x, y) = (i % w, i / w);
            let v: [u8; 3] = match kind {
                0 => [rnd() as u8, rnd() as u8, rnd() as u8],
                1 => [200, 200, 200],
                2 => [(x * 255 / w.max(2)) as u8, (y * 255 / h.max(2)) as u8, ((x + y) % 256) as u8],
                3 => if (x / 5 + y / 3) % 2 == 0 { [255, 255, 255] } else { [0, 0, 0] },
                4 => [255, 0, 255],
                _ => [(rnd() % 7) as u8 + 100, 128, (rnd() % 3) as u8],
            };
            v.into_iter().take(ch)
        }).collect()
    }

    #[test]
    fn rounding_is_round() {
        // Every value a coefficient can take against every table entry.
        for q in 1..=255u8 {
            let t = Quant::new(&[q; 64]);
            for base in (-40_000i32..40_000).step_by(64) {
                let mut c: [i32; 64] = std::array::from_fn(|i| base + i as i32);
                let want = c.map(|v| ((v / 8) as f32 / f32::from(q)).round() as i32);
                let mut nz = [0u8; 64];
                quantize(&mut c, &t, &mut nz);
                assert_eq!(c, want, "q {q} from {base}");
                assert_eq!(nz, want.map(|v| (v != 0) as u8));
            }
        }
    }

    #[test]
    fn same_bytes_as_the_image_crate() {
        // Once as this processor runs it, and once the build for any processor. (Other tests may encode while
        // the switch is set: either way gives the same bytes.)
        same_bytes();
        PLAIN.store(true, std::sync::atomic::Ordering::Relaxed);
        same_bytes();
        PLAIN.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn same_bytes() {
        let sizes = [(1, 1), (7, 9), (8, 8), (9, 17), (16, 8), (33, 70), (100, 37), (257, 129)];
        for (w, h) in sizes {
            for ch in [3, 1] {
                for kind in 0..6 {
                    let px = picture(w, h, ch, kind);
                    for quality in [1, 10, 49, 50, 75, 92, 100] {
                        let want = theirs(&px, w, h, ch, quality, None);
                        // One band, bands of one block row (every join there is), and the usual size.
                        for band in [1000, 1, 8] {
                            assert!(encode_in_bands(&px, w, h, ch, quality, None, band).unwrap() == want, "{w}x{h} ch {ch} kind {kind} q {quality} band {band}");
                        }
                    }
                }
            }
        }
        // A bigger one through the public way in, with a pixel density.
        for (ch, kind) in [(3, 0), (3, 2), (1, 0), (3, 5)] {
            let px = picture(1201, 803, ch, kind);
            assert!(encode(&px, 1201, 803, ch, 92, Some(300)).unwrap() == theirs(&px, 1201, 803, ch, 92, Some(300)), "ch {ch} kind {kind}");
        }
    }

    #[test]
    fn bands_of_a_few_bits_join_up() {
        // One grey block per band, each a handful of bits: several bands share one byte.
        let px = vec![128u8; 8 * 8 * 40];
        let want = theirs(&px, 8, 320, 1, 50, None);
        assert!(encode_in_bands(&px, 8, 320, 1, 50, None, 1).unwrap() == want);
        let px = picture(3, 400, 1, 5);
        assert!(encode_in_bands(&px, 3, 400, 1, 20, None, 1).unwrap() == theirs(&px, 3, 400, 1, 20, None));
    }

    #[test]
    fn sizes_jpeg_cannot_hold_are_errors() {
        assert!(encode(&[], 0, 5, 3, 90, None).is_err());
        assert!(encode(&[], 70_000, 1, 1, 90, None).is_err());
    }
}
