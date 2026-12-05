//! Pure no_std crypto used by the SSH client: X25519 key exchange,
//! Ed25519 host-key verification, SHA-512, ChaCha20-Poly1305 and base64.

const FE_MASK: u64 = (1u64 << 51) - 1;

/// Field element mod 2^255-19 in five 51-bit limbs.
#[derive(Clone, Copy)]
pub struct Fe(pub [u64; 5]);

const P_LIMBS: [u64; 5] = [
    0x7ffffffffffed,
    0x7ffffffffffff,
    0x7ffffffffffff,
    0x7ffffffffffff,
    0x7ffffffffffff,
];

fn fold(limbs: &mut [u64; 5]) {
    let carry = limbs[0] >> 51;
    limbs[0] &= FE_MASK;
    limbs[1] += carry;
    let carry = limbs[1] >> 51;
    limbs[1] &= FE_MASK;
    limbs[2] += carry;
    let carry = limbs[2] >> 51;
    limbs[2] &= FE_MASK;
    limbs[3] += carry;
    let carry = limbs[3] >> 51;
    limbs[3] &= FE_MASK;
    limbs[4] += carry;
    let top = limbs[4] >> 51;
    limbs[4] &= FE_MASK;
    limbs[0] += top * 19;
    let carry = limbs[0] >> 51;
    limbs[0] &= FE_MASK;
    limbs[1] += carry;
}

pub fn fe_zero() -> Fe {
    Fe([0; 5])
}

pub fn fe_one() -> Fe {
    Fe([1, 0, 0, 0, 0])
}

pub fn fe_from_bytes(bytes: &[u8; 32]) -> Fe {
    let load = |offset: usize| -> u64 {
        let mut value = 0u64;
        for index in 0..8 {
            value |= u64::from(bytes[offset + index]) << (8 * index);
        }
        value
    };
    let limbs = [
        load(0) & FE_MASK,
        (load(6) >> 3) & FE_MASK,
        (load(12) >> 6) & FE_MASK,
        (load(19) >> 1) & FE_MASK,
        (load(24) >> 12) & FE_MASK,
    ];
    Fe(limbs)
}

pub fn fe_to_bytes(value: &Fe) -> [u8; 32] {
    let mut limbs = value.0;
    loop {
        let top = limbs[4] >> 51;
        limbs[4] &= FE_MASK;
        limbs[0] += top * 19;
        let mut carry = limbs[0] >> 51;
        limbs[0] &= FE_MASK;
        limbs[1] += carry;
        carry = limbs[1] >> 51;
        limbs[1] &= FE_MASK;
        limbs[2] += carry;
        carry = limbs[2] >> 51;
        limbs[2] &= FE_MASK;
        limbs[3] += carry;
        carry = limbs[3] >> 51;
        limbs[3] &= FE_MASK;
        limbs[4] += carry;
        if limbs[4] >> 51 == 0 {
            break;
        }
    }
    // Canonicalize against p = 2^255 - 19: q = limbs + 19 - 2^255.
    let mut q0 = limbs[0] + 19;
    let mut q1 = limbs[1] + (q0 >> 51);
    q0 &= FE_MASK;
    let mut q2 = limbs[2] + (q1 >> 51);
    q1 &= FE_MASK;
    let mut q3 = limbs[3] + (q2 >> 51);
    q2 &= FE_MASK;
    let q4 = limbs[4] + (q3 >> 51);
    q3 &= FE_MASK;
    let borrow = q4 >> 51;
    let mask = 0u64.wrapping_sub(borrow & 1);
    limbs[0] = (limbs[0] & !mask) | (q0 & mask);
    limbs[1] = (limbs[1] & !mask) | (q1 & mask);
    limbs[2] = (limbs[2] & !mask) | (q2 & mask);
    limbs[3] = (limbs[3] & !mask) | (q3 & mask);
    limbs[4] = (limbs[4] & !mask) | (q4 & FE_MASK & mask);

    let mut bytes = [0u8; 32];
    let mut accumulator: u128 = 0;
    let mut bits = 0u32;
    let mut index = 0usize;
    for limb in limbs {
        accumulator |= u128::from(limb) << bits;
        bits += 51;
        while bits >= 8 && index < 32 {
            bytes[index] = (accumulator & 0xff) as u8;
            accumulator >>= 8;
            bits -= 8;
            index += 1;
        }
    }
    while index < 32 {
        bytes[index] = (accumulator & 0xff) as u8;
        accumulator >>= 8;
        index += 1;
    }
    bytes
}

fn fe_carried(value: Fe) -> Fe {
    let mut limbs = value.0;
    fold(&mut limbs);
    Fe(limbs)
}

pub fn fe_add(a: &Fe, b: &Fe) -> Fe {
    let mut limbs = [0u64; 5];
    for index in 0..5 {
        limbs[index] = a.0[index] + b.0[index];
    }
    fe_carried(Fe(limbs))
}

pub fn fe_sub(a: &Fe, b: &Fe) -> Fe {
    let mut limbs = [0u64; 5];
    for index in 0..5 {
        limbs[index] = a.0[index] + 2 * P_LIMBS[index] - b.0[index];
    }
    fe_carried(Fe(limbs))
}

pub fn fe_neg(a: &Fe) -> Fe {
    fe_sub(&fe_zero(), a)
}

pub fn fe_mul(a: &Fe, b: &Fe) -> Fe {
    let a0 = u128::from(a.0[0]);
    let a1 = u128::from(a.0[1]);
    let a2 = u128::from(a.0[2]);
    let a3 = u128::from(a.0[3]);
    let a4 = u128::from(a.0[4]);
    let b0 = u128::from(b.0[0]);
    let b1 = u128::from(b.0[1]);
    let b2 = u128::from(b.0[2]);
    let b3 = u128::from(b.0[3]);
    let b4 = u128::from(b.0[4]);
    let b1_19 = b1 * 19;
    let b2_19 = b2 * 19;
    let b3_19 = b3 * 19;
    let b4_19 = b4 * 19;
    let mut r0 = a0 * b0 + a1 * b4_19 + a2 * b3_19 + a3 * b2_19 + a4 * b1_19;
    let mut r1 = a0 * b1 + a1 * b0 + a2 * b4_19 + a3 * b3_19 + a4 * b2_19;
    let mut r2 = a0 * b2 + a1 * b1 + a2 * b0 + a3 * b4_19 + a4 * b3_19;
    let mut r3 = a0 * b3 + a1 * b2 + a2 * b1 + a3 * b0 + a4 * b4_19;
    let mut r4 = a0 * b4 + a1 * b3 + a2 * b2 + a3 * b1 + a4 * b0;
    let carry = r0 >> 51;
    r0 &= FE_MASK as u128;
    r1 += carry;
    let carry = r1 >> 51;
    r1 &= FE_MASK as u128;
    r2 += carry;
    let carry = r2 >> 51;
    r2 &= FE_MASK as u128;
    r3 += carry;
    let carry = r3 >> 51;
    r3 &= FE_MASK as u128;
    r4 += carry;
    let top = (r4 >> 51) as u64;
    r4 &= FE_MASK as u128;
    let mut limbs = [r0 as u64, r1 as u64, r2 as u64, r3 as u64, r4 as u64];
    limbs[0] += top * 19;
    let carry = limbs[0] >> 51;
    limbs[0] &= FE_MASK;
    limbs[1] += carry;
    Fe(limbs)
}

pub fn fe_sq(a: &Fe) -> Fe {
    fe_mul(a, a)
}

pub fn fe_cswap(a: &mut Fe, b: &mut Fe, swap: u8) {
    let mask = 0u64.wrapping_sub(u64::from(swap & 1));
    for index in 0..5 {
        let xor = a.0[index] ^ b.0[index];
        a.0[index] ^= xor & mask;
        b.0[index] ^= xor & mask;
    }
}

fn fe_pow(base: &Fe, exponent: &[u8; 32]) -> Fe {
    let mut result = fe_one();
    for byte_index in (0..32).rev() {
        let byte = exponent[byte_index];
        for bit in (0..8).rev() {
            result = fe_sq(&result);
            if (byte >> bit) & 1 == 1 {
                result = fe_mul(&result, &base);
            }
        }
    }
    result
}

pub fn fe_invert(value: &Fe) -> Fe {
    // p - 2 = 2^255 - 21.
    let mut exponent = [0xffu8; 32];
    exponent[0] = 0xeb;
    exponent[31] = 0x7f;
    fe_pow(value, &exponent)
}

pub fn fe_is_negative(value: &Fe) -> bool {
    // Ed25519 point sign: least significant bit of the canonical encoding.
    fe_to_bytes(value)[0] & 1 != 0
}

pub fn fe_eq(a: &Fe, b: &Fe) -> bool {
    fe_to_bytes(a) == fe_to_bytes(b)
}

/// X25519 (RFC 7748) scalar multiplication over Curve25519.
pub fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
    let mut clamped = *scalar;
    clamped[0] &= 248;
    clamped[31] &= 127;
    clamped[31] |= 64;
    let mut u = *point;
    u[31] &= 127;
    let x1 = fe_from_bytes(&u);
    let mut x2 = fe_one();
    let mut z2 = fe_zero();
    let mut x3 = x1;
    let mut z3 = fe_one();
    let mut swap = 0u8;
    let a24 = fe_from_bytes(&small(121665));
    for bit in (0..255).rev() {
        let scalar_bit = (clamped[bit >> 3] >> (bit & 7)) & 1;
        swap ^= scalar_bit;
        fe_cswap(&mut x2, &mut x3, swap);
        fe_cswap(&mut z2, &mut z3, swap);
        swap = scalar_bit;
        let a = fe_add(&x2, &z2);
        let aa = fe_sq(&a);
        let b = fe_sub(&x2, &z2);
        let bb = fe_sq(&b);
        let e = fe_sub(&aa, &bb);
        let c = fe_add(&x3, &z3);
        let d = fe_sub(&x3, &z3);
        let da = fe_mul(&d, &a);
        let cb = fe_mul(&c, &b);
        x3 = fe_sq(&fe_add(&da, &cb));
        z3 = fe_mul(&x1, &fe_sq(&fe_sub(&da, &cb)));
        x2 = fe_mul(&aa, &bb);
        z2 = fe_mul(&e, &fe_add(&fe_mul(&a24, &e), &aa));
    }
    fe_cswap(&mut x2, &mut x3, swap);
    fe_cswap(&mut z2, &mut z3, swap);
    fe_to_bytes(&fe_mul(&x2, &fe_invert(&z2)))
}

fn small(value: u64) -> [u8; 32] {
    let mut bytes = [0u8; 32];
    bytes[..8].copy_from_slice(&value.to_le_bytes());
    bytes
}

// --- Ed25519 point arithmetic (extended coordinates, a = -1) ---

#[derive(Clone, Copy)]
pub struct Ge {
    pub x: Fe,
    pub y: Fe,
    pub z: Fe,
    pub t: Fe,
}

fn ge_identity() -> Ge {
    Ge {
        x: fe_zero(),
        y: fe_one(),
        z: fe_one(),
        t: fe_zero(),
    }
}

fn ge_d() -> Fe {
    // d = -121665/121666 mod p
    let numerator = fe_neg(&fe_from_bytes(&small(121665)));
    fe_mul(&numerator, &fe_invert(&fe_from_bytes(&small(121666))))
}

fn ge_add(p: &Ge, q: &Ge) -> Ge {
    let d = ge_d();
    let a = fe_mul(&fe_sub(&p.y, &p.x), &fe_sub(&q.y, &q.x));
    let b = fe_mul(&fe_add(&p.y, &p.x), &fe_add(&q.y, &q.x));
    let c = fe_mul(&fe_mul(&p.t, &q.t), &fe_mul(&d, &fe_from_bytes(&small(2))));
    let d2 = fe_mul(&p.z, &fe_mul(&q.z, &fe_from_bytes(&small(2))));
    let e = fe_sub(&b, &a);
    let f = fe_sub(&d2, &c);
    let g = fe_add(&d2, &c);
    let h = fe_add(&b, &a);
    Ge {
        x: fe_mul(&e, &f),
        y: fe_mul(&g, &h),
        z: fe_mul(&f, &g),
        t: fe_mul(&e, &h),
    }
}

fn ge_double(p: &Ge) -> Ge {
    let a = fe_sq(&p.x);
    let b = fe_sq(&p.y);
    let c = fe_mul(&fe_sq(&p.z), &fe_from_bytes(&small(2)));
    let h = fe_add(&a, &b);
    let e = fe_sub(&h, &fe_sq(&fe_add(&p.x, &p.y)));
    let g = fe_sub(&a, &b);
    let f = fe_add(&c, &g);
    Ge {
        x: fe_mul(&e, &f),
        y: fe_mul(&g, &h),
        z: fe_mul(&f, &g),
        t: fe_mul(&e, &h),
    }
}

fn ge_neg(p: &Ge) -> Ge {
    Ge {
        x: fe_neg(&p.x),
        y: p.y,
        z: p.z,
        t: fe_neg(&p.t),
    }
}

fn ge_scalar_mult(scalar: &[u8], point: &Ge) -> Ge {
    let mut result = ge_identity();
    let mut seen = false;
    for byte_index in (0..scalar.len()).rev() {
        let byte = scalar[byte_index];
        for bit in (0..8).rev() {
            if seen {
                result = ge_double(&result);
            }
            if (byte >> bit) & 1 == 1 {
                result = if seen { ge_add(&result, point) } else { *point };
                seen = true;
            }
        }
    }
    result
}

fn ge_decompress(bytes: &[u8; 32]) -> Option<Ge> {
    let sign = bytes[31] & 0x80 != 0;
    let mut y_bytes = *bytes;
    y_bytes[31] &= 0x7f;
    let y = fe_from_bytes(&y_bytes);
    let y2 = fe_sq(&y);
    let u = fe_sub(&y2, &fe_one());
    let v = fe_add(&fe_mul(&ge_d(), &y2), &fe_one());
    // x^2 = u/v; x = (u/v)^((p+3)/8), (p+3)/8 = 2^252 - 2
    let mut exponent = [0xffu8; 32];
    exponent[0] = 0xfe;
    exponent[31] = 0x0f;
    let quotient = fe_mul(&u, &fe_invert(&v));
    let mut x = fe_pow(&quotient, &exponent);
    let mut check = fe_mul(&fe_sq(&x), &v);
    if !fe_eq(&check, &u) {
        // v*x^2 == -u; multiply by sqrt(-1) = 2^((p-1)/4) = 2^(2^253 - 5)
        let mut sqrt_exponent = [0xffu8; 32];
        sqrt_exponent[0] = 0xfb;
        sqrt_exponent[31] = 0x1f;
        x = fe_mul(&x, &fe_pow(&fe_from_bytes(&small(2)), &sqrt_exponent));
        check = fe_mul(&fe_sq(&x), &v);
        if !fe_eq(&check, &u) {
            return None;
        }
    }
    if fe_is_negative(&x) != sign {
        x = fe_neg(&x);
    }
    Some(Ge {
        x,
        y,
        z: fe_one(),
        t: fe_mul(&x, &y),
    })
}

fn ge_compress(p: &Ge) -> [u8; 32] {
    let z_inv = fe_invert(&p.z);
    let x = fe_mul(&p.x, &z_inv);
    let y = fe_mul(&p.y, &z_inv);
    let mut bytes = fe_to_bytes(&y);
    if fe_is_negative(&x) {
        bytes[31] |= 0x80;
    }
    bytes
}

fn ge_base() -> Ge {
    let mut encoded = [0x66u8; 32];
    encoded[0] = 0x58;
    ge_decompress(&encoded).expect("curve25519 base point is valid")
}

/// Verify an Ed25519 signature (RFC 8032, cofactorless check).
pub fn ed25519_verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    // Group order L = 2^252 + 27742317777372353535851937790883648493,
    // little-endian.
    let l = [
        0xedu8, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x10,
    ];
    let mut s = [0u8; 32];
    s.copy_from_slice(&signature[32..64]);
    if !is_below_l(&s, &l) {
        return false;
    }
    let a = match ge_decompress(public_key) {
        Some(point) => point,
        None => return false,
    };
    let r_bytes = {
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(&signature[0..32]);
        bytes
    };
    let hash = sha512(&[&signature[0..32], public_key, message]);
    let base = ge_base();
    let p1 = ge_scalar_mult(&s, &base);
    let p2 = ge_scalar_mult(&hash, &ge_neg(&a));
    let t = ge_add(&p1, &p2);
    ge_compress(&t) == r_bytes
}

fn is_below_l(value: &[u8; 32], l: &[u8; 32]) -> bool {
    for index in (0..32).rev() {
        if value[index] < l[index] {
            return true;
        }
        if value[index] > l[index] {
            return false;
        }
    }
    false
}

// --- SHA-512 ---

const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

pub fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    let mut state = [
        0x6a09e667f3bcc908u64,
        0xbb67ae8584caa73b,
        0x3c6ef372fe94f82b,
        0xa54ff53a5f1d36f1,
        0x510e527fade682d1,
        0x9b05688c2b3e6c1f,
        0x1f83d9abfb41bd6b,
        0x5be0cd19137e2179,
    ];
    let mut block = [0u8; 128];
    let mut position = 0usize;
    let mut length = 0u128;
    for part in parts {
        length += part.len() as u128;
    }
    for part in parts {
        for &byte in part.iter() {
            block[position] = byte;
            position += 1;
            if position == 128 {
                compress512(&mut state, &block);
                position = 0;
            }
        }
    }
    let bit_length = length.wrapping_mul(8);
    if position < 112 {
        block[position] = 0x80;
        for index in position + 1..112 {
            block[index] = 0;
        }
        block[112..128].copy_from_slice(&bit_length.to_be_bytes());
        compress512(&mut state, &block);
    } else {
        block[position] = 0x80;
        for index in position + 1..128 {
            block[index] = 0;
        }
        compress512(&mut state, &block);
        let mut final_block = [0u8; 128];
        final_block[112..128].copy_from_slice(&bit_length.to_be_bytes());
        compress512(&mut state, &final_block);
    }
    let mut output = [0u8; 64];
    for (index, word) in state.iter().enumerate() {
        output[index * 8..index * 8 + 8].copy_from_slice(&word.to_be_bytes());
    }
    output
}

fn compress512(state: &mut [u64; 8], block: &[u8; 128]) {
    let mut words = [0u64; 80];
    for (index, bytes) in block.as_chunks::<8>().0.iter().enumerate() {
        words[index] = u64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
    }
    for index in 16..80 {
        let s0 = words[index - 15].rotate_right(1)
            ^ words[index - 15].rotate_right(8)
            ^ (words[index - 15] >> 7);
        let s1 = words[index - 2].rotate_right(19)
            ^ words[index - 2].rotate_right(61)
            ^ (words[index - 2] >> 6);
        words[index] = words[index - 16]
            .wrapping_add(s0)
            .wrapping_add(words[index - 7])
            .wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for index in 0..80 {
        let sum1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
        let choose = (e & f) ^ ((!e) & g);
        let temp1 = h
            .wrapping_add(sum1)
            .wrapping_add(choose)
            .wrapping_add(SHA512_K[index])
            .wrapping_add(words[index]);
        let sum0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = sum0.wrapping_add(majority);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }
    for (value, addition) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *value = value.wrapping_add(addition);
    }
}

// --- ChaCha20 (RFC 8439) ---

fn chacha_quarter_round(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(7);
}

fn chacha_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut state = [0u32; 16];
    state[0] = 0x61707865;
    state[1] = 0x3320646e;
    state[2] = 0x79622d32;
    state[3] = 0x6b206574;
    for index in 0..8 {
        state[4 + index] = u32::from_le_bytes([
            key[index * 4],
            key[index * 4 + 1],
            key[index * 4 + 2],
            key[index * 4 + 3],
        ]);
    }
    state[12] = counter;
    for index in 0..3 {
        state[13 + index] = u32::from_le_bytes([
            nonce[index * 4],
            nonce[index * 4 + 1],
            nonce[index * 4 + 2],
            nonce[index * 4 + 3],
        ]);
    }
    let mut working = state;
    for _ in 0..10 {
        chacha_quarter_round(&mut working, 0, 4, 8, 12);
        chacha_quarter_round(&mut working, 1, 5, 9, 13);
        chacha_quarter_round(&mut working, 2, 6, 10, 14);
        chacha_quarter_round(&mut working, 3, 7, 11, 15);
        chacha_quarter_round(&mut working, 0, 5, 10, 15);
        chacha_quarter_round(&mut working, 1, 6, 11, 12);
        chacha_quarter_round(&mut working, 2, 7, 8, 13);
        chacha_quarter_round(&mut working, 3, 4, 9, 14);
    }
    let mut output = [0u8; 64];
    for index in 0..16 {
        let value = working[index].wrapping_add(state[index]);
        output[index * 4..index * 4 + 4].copy_from_slice(&value.to_le_bytes());
    }
    output
}

/// 12-byte chacha20-poly1305 nonce for a packet sequence number.
pub fn chacha_nonce(sequence: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..8].copy_from_slice(&sequence.to_le_bytes());
    nonce
}

/// XOR `data` with the ChaCha20 keystream starting at `counter`.
pub fn chacha20_xor(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    let mut counter = counter;
    for chunk in data.as_chunks_mut::<64>().0 {
        let block = chacha_block(key, counter, &nonce);
        for (index, byte) in chunk.iter_mut().enumerate() {
            *byte ^= block[index];
        }
        counter = counter.wrapping_add(1);
    }
    let complete = data.len() / 64 * 64;
    let remainder = &mut data[complete..];
    if !remainder.is_empty() {
        let block = chacha_block(key, counter, &nonce);
        for (index, byte) in remainder.iter_mut().enumerate() {
            *byte ^= block[index];
        }
    }
}

// --- Poly1305 (RFC 8439, 26-bit limb implementation) ---

const POLY_MASK: u32 = (1 << 26) - 1;

pub struct Poly1305 {
    r: [u32; 5],
    h: [u32; 5],
    pad: [u32; 4],
    leftover: [u8; 16],
    leftover_length: usize,
}

impl Poly1305 {
    pub fn new(key: &[u8; 32]) -> Poly1305 {
        let t0 = u32::from_le_bytes([key[0], key[1], key[2], key[3]]);
        let t1 = u32::from_le_bytes([key[4], key[5], key[6], key[7]]);
        let t2 = u32::from_le_bytes([key[8], key[9], key[10], key[11]]);
        let t3 = u32::from_le_bytes([key[12], key[13], key[14], key[15]]);
        let r = [
            t0 & 0x3ffffff,
            ((t0 >> 26) | (t1 << 6)) & 0x3ffff03,
            ((t1 >> 20) | (t2 << 12)) & 0x3ffc0ff,
            ((t2 >> 14) | (t3 << 18)) & 0x3f03fff,
            (t3 >> 8) & 0x00fffff,
        ];
        Poly1305 {
            r,
            h: [0; 5],
            pad: [
                u32::from_le_bytes([key[16], key[17], key[18], key[19]]),
                u32::from_le_bytes([key[20], key[21], key[22], key[23]]),
                u32::from_le_bytes([key[24], key[25], key[26], key[27]]),
                u32::from_le_bytes([key[28], key[29], key[30], key[31]]),
            ],
            leftover: [0; 16],
            leftover_length: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        if self.leftover_length > 0 {
            let take = (16 - self.leftover_length).min(data.len());
            self.leftover[self.leftover_length..self.leftover_length + take]
                .copy_from_slice(&data[..take]);
            self.leftover_length += take;
            data = &data[take..];
            if self.leftover_length == 16 {
                let block = self.leftover;
                self.process(&block, 1 << 24);
                self.leftover_length = 0;
            }
        }
        while data.len() >= 16 {
            let (block, rest) = data.split_at(16);
            let block: [u8; 16] = block.try_into().expect("16 bytes");
            self.process(&block, 1 << 24);
            data = rest;
        }
        if !data.is_empty() {
            self.leftover[..data.len()].copy_from_slice(data);
            self.leftover_length = data.len();
        }
    }

    fn process(&mut self, block: &[u8; 16], high_bit: u32) {
        let t0 = u32::from_le_bytes([block[0], block[1], block[2], block[3]]);
        let t1 = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
        let t2 = u32::from_le_bytes([block[8], block[9], block[10], block[11]]);
        let t3 = u32::from_le_bytes([block[12], block[13], block[14], block[15]]);
        let mut h = self.h;
        h[0] += t0 & POLY_MASK;
        h[1] += ((t0 >> 26) | (t1 << 6)) & POLY_MASK;
        h[2] += ((t1 >> 20) | (t2 << 12)) & POLY_MASK;
        h[3] += ((t2 >> 14) | (t3 << 18)) & POLY_MASK;
        h[4] += (t3 >> 8) | high_bit;
        let r = self.r;
        let s1 = u64::from(r[1]) * 5;
        let s2 = u64::from(r[2]) * 5;
        let s3 = u64::from(r[3]) * 5;
        let s4 = u64::from(r[4]) * 5;
        let h0 = u64::from(h[0]);
        let h1 = u64::from(h[1]);
        let h2 = u64::from(h[2]);
        let h3 = u64::from(h[3]);
        let h4 = u64::from(h[4]);
        let r0 = u64::from(r[0]);
        let r1 = u64::from(r[1]);
        let r2 = u64::from(r[2]);
        let r3 = u64::from(r[3]);
        let r4 = u64::from(r[4]);
        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;
        let mut c = (d0 >> 26) as u32;
        h[0] = (d0 & u64::from(POLY_MASK)) as u32;
        let d1 = d1 + u64::from(c);
        c = (d1 >> 26) as u32;
        h[1] = (d1 & u64::from(POLY_MASK)) as u32;
        let d2 = d2 + u64::from(c);
        c = (d2 >> 26) as u32;
        h[2] = (d2 & u64::from(POLY_MASK)) as u32;
        let d3 = d3 + u64::from(c);
        c = (d3 >> 26) as u32;
        h[3] = (d3 & u64::from(POLY_MASK)) as u32;
        let d4 = d4 + u64::from(c);
        c = (d4 >> 26) as u32;
        h[4] = (d4 & u64::from(POLY_MASK)) as u32;
        h[0] += c * 5;
        let c2 = h[0] >> 26;
        h[0] &= POLY_MASK;
        h[1] += c2;
        self.h = h;
    }

    pub fn finish(mut self) -> [u8; 16] {
        if self.leftover_length > 0 {
            let mut block = [0u8; 16];
            block[..self.leftover_length].copy_from_slice(&self.leftover[..self.leftover_length]);
            block[self.leftover_length] = 1;
            let high_bit = u32::from(block[15]) << 24;
            self.process(&block, high_bit);
        }
        let mut h = self.h;
        let mut carry = h[0] >> 26;
        h[0] &= POLY_MASK;
        h[1] += carry;
        carry = h[1] >> 26;
        h[1] &= POLY_MASK;
        h[2] += carry;
        carry = h[2] >> 26;
        h[2] &= POLY_MASK;
        h[3] += carry;
        carry = h[3] >> 26;
        h[3] &= POLY_MASK;
        h[4] += carry;
        carry = h[4] >> 26;
        h[4] &= POLY_MASK;
        h[0] += carry * 5;
        let c2 = h[0] >> 26;
        h[0] &= POLY_MASK;
        h[1] += c2;

        // Compute h + -p; if that did not underflow, h >= p and we take it.
        let mut g0 = h[0].wrapping_add(5);
        let mut g1 = h[1].wrapping_add(g0 >> 26);
        g0 &= POLY_MASK;
        let mut g2 = h[2].wrapping_add(g1 >> 26);
        g1 &= POLY_MASK;
        let mut g3 = h[3].wrapping_add(g2 >> 26);
        g2 &= POLY_MASK;
        let g4 = h[4].wrapping_add(g3 >> 26).wrapping_sub(1 << 26);
        g3 &= POLY_MASK;
        let mask = u32::from((g4 >> ((8 * core::mem::size_of::<u32>()) - 1)) == 0).wrapping_sub(1);
        for index in 0..5 {
            let g = match index {
                0 => g0,
                1 => g1,
                2 => g2,
                3 => g3,
                _ => g4,
            };
            h[index] = (h[index] & mask) | (g & !mask);
        }

        let mut words = [
            h[0] | (h[1] << 26),
            (h[1] >> 6) | (h[2] << 20),
            (h[2] >> 12) | (h[3] << 14),
            (h[3] >> 18) | (h[4] << 8),
        ];
        // tag = (h + pad) mod 2^128.
        let mut carry = 0u64;
        for index in 0..4 {
            let sum = u64::from(words[index]) + u64::from(self.pad[index]) + carry;
            words[index] = sum as u32;
            carry = sum >> 32;
        }
        let mut output = [0u8; 16];
        for (index, word) in words.iter().enumerate() {
            output[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        output
    }
}

pub fn poly1305_mac(key: &[u8; 32], aad: &[u8], data: &[u8]) -> [u8; 16] {
    let mut mac = Poly1305::new(key);
    mac.update(aad);
    mac.update(data);
    mac.finish()
}

// --- base64 ---

const BASE64_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 without padding; returns the number of bytes written.
pub fn base64_encode(data: &[u8], output: &mut [u8]) -> usize {
    let mut length = 0usize;
    let mut emit = |value: u8| {
        if length < output.len() {
            output[length] = value;
            length += 1;
        }
    };
    let mut chunks = data.as_chunks::<3>().0.iter();
    for chunk in chunks.by_ref() {
        let value = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        for shift in [18, 12, 6, 0] {
            emit(BASE64_ALPHABET[(value >> shift) as usize & 63]);
        }
    }
    let remainder = &data[data.len() / 3 * 3..];
    if !remainder.is_empty() {
        let mut chunk = [0u8; 3];
        chunk[..remainder.len()].copy_from_slice(remainder);
        let value = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        let symbols = match remainder.len() {
            1 => 2,
            _ => 3,
        };
        for shift in [18u32, 12, 6, 0].iter().take(symbols) {
            emit(BASE64_ALPHABET[(value >> shift) as usize & 63]);
        }
    }
    length
}
