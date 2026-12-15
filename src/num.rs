//! Exact integer predicates (i128, documented bit budgets) and arbitrary-precision
//! BigInt / BigRat arithmetic with zero external crate dependencies.
//!
//! Bit budgets for integer inputs in [-1_000_000, +1_000_000] mm (~21 bits):
//! - cross128(a, b, c): 43 bits -> fits i128 easily.
//! - homogeneous intersection (X, Y, W): 64 / 64 / 43 bits -> fits i128.
//! - orient2d(intersection, input_line): 87 bits -> fits i128.
//! - shoelace sum of rational intersection polygons: >128 bits -> MUST use BigRat.

use std::cmp::Ordering;
use std::ops::{Add, Div, Mul, Neg, Sub};

pub type Pt = [i64; 2];

#[inline]
pub fn cross128(a: Pt, b: Pt, c: Pt) -> i128 {
    (b[0] as i128 - a[0] as i128) * (c[1] as i128 - a[1] as i128)
        - (b[1] as i128 - a[1] as i128) * (c[0] as i128 - a[0] as i128)
}

#[inline]
pub fn on_seg128(a: Pt, b: Pt, p: Pt) -> bool {
    cross128(a, b, p) == 0
        && a[0].min(b[0]) <= p[0]
        && p[0] <= a[0].max(b[0])
        && a[1].min(b[1]) <= p[1]
        && p[1] <= a[1].max(b[1])
}

#[inline]
pub fn proper_cross128(a: Pt, b: Pt, c: Pt, d: Pt) -> bool {
    let c1 = cross128(a, b, c).signum();
    let c2 = cross128(a, b, d).signum();
    let c3 = cross128(c, d, a).signum();
    let c4 = cross128(c, d, b).signum();
    c1 * c2 < 0 && c3 * c4 < 0
}

/// Exact floor(sqrt(n)) for n >= 0.
pub fn isqrt128(n: i128) -> i128 {
    assert!(n >= 0, "isqrt128 of negative");
    if n < 2 {
        return n;
    }
    let mut x = (n as f64).sqrt() as i128;
    while x * x > n {
        x -= 1;
    }
    while (x + 1) * (x + 1) <= n {
        x += 1;
    }
    x
}

/// Exact floor(a / b) for b != 0.
pub fn floor_div128(a: i128, b: i128) -> i128 {
    let q = a / b;
    if (a % b != 0) && ((a < 0) != (b < 0)) { q - 1 } else { q }
}

/// Correctly-rounded f64 sqrt of an exact integer squared length (exact while sq < 2^53).
#[inline]
pub fn len_from_sq(sq: i128) -> f64 {
    (sq as f64).sqrt()
}

pub fn gcd128(mut a: i128, mut b: i128) -> i128 {
    a = a.abs();
    b = b.abs();
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

// ---------------------------------------------------------------------------
// Arbitrary-precision signed integer (base 2^32, little-endian limbs)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BigInt {
    neg: bool,
    limbs: Vec<u32>, // no trailing zeros; zero is neg=false, limbs=[]
}

impl BigInt {
    pub fn zero() -> Self {
        Self { neg: false, limbs: Vec::new() }
    }

    pub fn one() -> Self {
        Self { neg: false, limbs: vec![1] }
    }

    pub fn from_i128(v: i128) -> Self {
        if v == 0 {
            return Self::zero();
        }
        let neg = v < 0;
        let mut mag = v.unsigned_abs();
        let mut limbs = Vec::new();
        while mag > 0 {
            limbs.push((mag & 0xffff_ffff) as u32);
            mag >>= 32;
        }
        Self { neg, limbs }
    }

    pub fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    pub fn is_neg(&self) -> bool {
        self.neg && !self.limbs.is_empty()
    }

    pub fn signum(&self) -> i32 {
        if self.limbs.is_empty() {
            0
        } else if self.neg {
            -1
        } else {
            1
        }
    }

    pub fn abs(&self) -> Self {
        Self { neg: false, limbs: self.limbs.clone() }
    }

    fn normalize(&mut self) {
        while self.limbs.last() == Some(&0) {
            self.limbs.pop();
        }
        if self.limbs.is_empty() {
            self.neg = false;
        }
    }

    fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
        if a.len() != b.len() {
            return a.len().cmp(&b.len());
        }
        for i in (0..a.len()).rev() {
            if a[i] != b[i] {
                return a[i].cmp(&b[i]);
            }
        }
        Ordering::Equal
    }

    fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
        let n = a.len().max(b.len());
        let mut out = Vec::with_capacity(n + 1);
        let mut carry = 0u64;
        for i in 0..n {
            let av = *a.get(i).unwrap_or(&0) as u64;
            let bv = *b.get(i).unwrap_or(&0) as u64;
            let s = av + bv + carry;
            out.push(s as u32);
            carry = s >> 32;
        }
        if carry > 0 {
            out.push(carry as u32);
        }
        out
    }

    // Assumes |a| >= |b|
    fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
        let mut out = Vec::with_capacity(a.len());
        let mut borrow = 0i64;
        for i in 0..a.len() {
            let av = a[i] as i64;
            let bv = *b.get(i).unwrap_or(&0) as i64;
            let mut d = av - bv - borrow;
            if d < 0 {
                d += 1i64 << 32;
                borrow = 1;
            } else {
                borrow = 0;
            }
            out.push(d as u32);
        }
        while out.last() == Some(&0) {
            out.pop();
        }
        out
    }

    fn mul_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
        if a.is_empty() || b.is_empty() {
            return Vec::new();
        }
        let mut out = vec![0u32; a.len() + b.len()];
        for (i, &ai) in a.iter().enumerate() {
            let mut carry = 0u64;
            let ai64 = ai as u64;
            for (j, &bj) in b.iter().enumerate() {
                let prod = ai64 * (bj as u64) + (out[i + j] as u64) + carry;
                out[i + j] = prod as u32;
                carry = prod >> 32;
            }
            out[i + b.len()] = carry as u32;
        }
        while out.last() == Some(&0) {
            out.pop();
        }
        out
    }

    fn bit_len_mag(a: &[u32]) -> usize {
        if a.is_empty() {
            0
        } else {
            (a.len() - 1) * 32 + (32 - a[a.len() - 1].leading_zeros() as usize)
        }
    }

    fn get_bit_mag(a: &[u32], bit: usize) -> bool {
        let limb = bit / 32;
        if limb >= a.len() {
            false
        } else {
            (a[limb] >> (bit % 32)) & 1 != 0
        }
    }

    fn shl1_add_bit(a: &mut Vec<u32>, bit: bool) {
        let mut carry = if bit { 1u32 } else { 0u32 };
        for x in a.iter_mut() {
            let next_carry = *x >> 31;
            *x = (*x << 1) | carry;
            carry = next_carry;
        }
        if carry != 0 {
            a.push(carry);
        }
    }

    fn shl_mag(a: &[u32], bits: usize) -> Vec<u32> {
        if a.is_empty() {
            return Vec::new();
        }
        let (limbs, sh) = (bits / 32, bits % 32);
        let mut out = vec![0u32; limbs];
        let mut carry = 0u32;
        for &x in a {
            if sh == 0 {
                out.push(x);
            } else {
                out.push((x << sh) | carry);
                carry = x >> (32 - sh);
            }
        }
        if carry != 0 {
            out.push(carry);
        }
        out
    }

    /// Exact `2^bits * self` (sign preserved).
    pub fn shl(&self, bits: usize) -> Self {
        Self { neg: self.neg, limbs: Self::shl_mag(&self.limbs, bits) }
    }

    pub fn bit_len(&self) -> usize {
        Self::bit_len_mag(&self.limbs)
    }

    fn set_bit_mag(a: &mut Vec<u32>, bit: usize) {
        let limb = bit / 32;
        if limb >= a.len() {
            a.resize(limb + 1, 0);
        }
        a[limb] |= 1u32 << (bit % 32);
    }

    fn div_rem_mag(num: &[u32], den: &[u32]) -> (Vec<u32>, Vec<u32>) {
        assert!(!den.is_empty(), "BigInt division by zero");
        match Self::cmp_mag(num, den) {
            Ordering::Less => return (Vec::new(), num.to_vec()),
            Ordering::Equal => return (vec![1], Vec::new()),
            Ordering::Greater => {}
        }
        if den.len() == 1 {
            let d = den[0] as u64;
            let mut q = vec![0u32; num.len()];
            let mut rem = 0u64;
            for i in (0..num.len()).rev() {
                let cur = (rem << 32) | (num[i] as u64);
                q[i] = (cur / d) as u32;
                rem = cur % d;
            }
            while q.last() == Some(&0) {
                q.pop();
            }
            let r = if rem == 0 { Vec::new() } else { vec![rem as u32] };
            return (q, r);
        }
        let bits = Self::bit_len_mag(num);
        let mut q = Vec::new();
        let mut r = Vec::new();
        for bit in (0..bits).rev() {
            Self::shl1_add_bit(&mut r, Self::get_bit_mag(num, bit));
            if Self::cmp_mag(&r, den) != Ordering::Less {
                r = Self::sub_mag(&r, den);
                Self::set_bit_mag(&mut q, bit);
            }
        }
        while q.last() == Some(&0) {
            q.pop();
        }
        while r.last() == Some(&0) {
            r.pop();
        }
        (q, r)
    }

    pub fn div_exact(&self, rhs: &Self) -> Self {
        let (q, r) = Self::div_rem_mag(&self.limbs, &rhs.limbs);
        debug_assert!(r.is_empty());
        let mut out = Self { neg: self.neg ^ rhs.neg, limbs: q };
        out.normalize();
        out
    }

    /// Euclidean quotient and remainder for non-negative BigInt (`rhs > 0`).
    pub fn div_rem_nonneg(&self, rhs: &Self) -> (Self, Self) {
        assert!(!self.neg && !rhs.neg && !rhs.is_zero());
        let (q, r) = Self::div_rem_mag(&self.limbs, &rhs.limbs);
        (Self { neg: false, limbs: q }, Self { neg: false, limbs: r })
    }

    /// Exact integer floor(sqrt(n)) for non-negative BigInt.
    pub fn isqrt(&self) -> Self {
        assert!(!self.neg, "BigInt::isqrt of negative");
        if self.limbs.is_empty() || self.limbs == [1] {
            return self.clone();
        }
        let bits = self.bit_len();
        let mut x = Self::one().shl((bits + 1) / 2);
        let two = Self::from_i128(2);
        loop {
            let (q, _) = self.div_rem_nonneg(&x);
            let sum = &x + &q;
            let (y, _) = sum.div_rem_nonneg(&two);
            if y >= x {
                return x;
            }
            x = y;
        }
    }

    pub fn gcd(a: &Self, b: &Self) -> Self {
        let mut x = a.limbs.clone();
        let mut y = b.limbs.clone();
        while !y.is_empty() {
            let (_, r) = Self::div_rem_mag(&x, &y);
            x = y;
            y = r;
        }
        Self { neg: false, limbs: x }
    }

    pub fn lcm(a: &Self, b: &Self) -> Self {
        if a.is_zero() || b.is_zero() {
            return Self::zero();
        }
        let g = Self::gcd(a, b);
        &a.abs().div_exact(&g) * &b.abs()
    }

    pub fn to_u128(&self) -> Option<u128> {
        if self.neg || self.limbs.len() > 4 {
            return None;
        }
        let mut acc = 0u128;
        for &limb in self.limbs.iter().rev() {
            acc = (acc << 32) | (limb as u128);
        }
        Some(acc)
    }

    pub fn to_i128(&self) -> Option<i128> {
        if self.limbs.len() > 4 {
            return None;
        }
        let mut mag = 0u128;
        for &limb in self.limbs.iter().rev() {
            mag = (mag << 32) | (limb as u128);
        }
        if self.neg {
            if mag == (i128::MAX as u128) + 1 {
                Some(i128::MIN)
            } else if mag <= i128::MAX as u128 {
                Some(-(mag as i128))
            } else {
                None
            }
        } else if mag <= i128::MAX as u128 {
            Some(mag as i128)
        } else {
            None
        }
    }

    pub fn to_f64(&self) -> f64 {
        let mut acc = 0.0f64;
        for &limb in self.limbs.iter().rev() {
            acc = acc * 4294967296.0 + (limb as f64);
        }
        if self.neg { -acc } else { acc }
    }

    pub fn to_dec_string(&self) -> String {
        if self.limbs.is_empty() {
            return "0".to_string();
        }
        let mut cur = self.limbs.clone();
        let mut chunks = Vec::new();
        let ten9 = [1_000_000_000u32];
        while !cur.is_empty() {
            let (q, r) = Self::div_rem_mag(&cur, &ten9);
            let rem = *r.first().unwrap_or(&0);
            chunks.push(rem);
            cur = q;
        }
        let mut s = String::new();
        if self.neg {
            s.push('-');
        }
        if let Some(&top) = chunks.last() {
            s.push_str(&top.to_string());
        }
        for &c in chunks.iter().rev().skip(1) {
            s.push_str(&format!("{c:09}"));
        }
        s
    }
}

impl Ord for BigInt {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.is_neg(), other.is_neg()) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => Self::cmp_mag(&self.limbs, &other.limbs),
            (true, true) => Self::cmp_mag(&other.limbs, &self.limbs),
        }
    }
}

impl PartialOrd for BigInt {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Neg for &BigInt {
    type Output = BigInt;
    fn neg(self) -> BigInt {
        if self.limbs.is_empty() {
            BigInt::zero()
        } else {
            BigInt { neg: !self.neg, limbs: self.limbs.clone() }
        }
    }
}

impl Add for &BigInt {
    type Output = BigInt;
    fn add(self, rhs: &BigInt) -> BigInt {
        if self.neg == rhs.neg {
            let mut out = BigInt { neg: self.neg, limbs: BigInt::add_mag(&self.limbs, &rhs.limbs) };
            out.normalize();
            out
        } else {
            match BigInt::cmp_mag(&self.limbs, &rhs.limbs) {
                Ordering::Equal => BigInt::zero(),
                Ordering::Greater => BigInt { neg: self.neg, limbs: BigInt::sub_mag(&self.limbs, &rhs.limbs) },
                Ordering::Less => BigInt { neg: rhs.neg, limbs: BigInt::sub_mag(&rhs.limbs, &self.limbs) },
            }
        }
    }
}

impl Sub for &BigInt {
    type Output = BigInt;
    fn sub(self, rhs: &BigInt) -> BigInt {
        self + &(-rhs)
    }
}

impl Mul for &BigInt {
    type Output = BigInt;
    fn mul(self, rhs: &BigInt) -> BigInt {
        let mut out = BigInt {
            neg: self.neg ^ rhs.neg,
            limbs: BigInt::mul_mag(&self.limbs, &rhs.limbs),
        };
        out.normalize();
        out
    }
}

// ---------------------------------------------------------------------------
// Exact reduced rational BigRat (den > 0, gcd(|num|, den) == 1)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BigRat {
    pub num: BigInt,
    pub den: BigInt,
}

impl BigRat {
    pub fn zero() -> Self {
        Self { num: BigInt::zero(), den: BigInt::one() }
    }

    pub fn from_i128(v: i128) -> Self {
        Self { num: BigInt::from_i128(v), den: BigInt::one() }
    }

    pub fn new(mut num: BigInt, mut den: BigInt) -> Self {
        assert!(!den.is_zero(), "BigRat zero denominator");
        if num.is_zero() {
            return Self::zero();
        }
        if den.is_neg() {
            num = -&num;
            den = -&den;
        }
        let g = BigInt::gcd(&num, &den);
        if g.limbs != [1] {
            num = num.div_exact(&g);
            den = den.div_exact(&g);
        }
        Self { num, den }
    }

    pub fn is_zero(&self) -> bool {
        self.num.is_zero()
    }

    pub fn is_pos(&self) -> bool {
        self.num.signum() > 0
    }

    pub fn signum(&self) -> i32 {
        self.num.signum()
    }

    pub fn abs(&self) -> Self {
        Self { num: self.num.abs(), den: self.den.clone() }
    }

    /// Nearest-ish f64. L0.4 fix: the L0.3 `num.to_f64() / den.to_f64()` returned NaN (inf/inf)
    /// once both reduced parts exceeded ~2^1024, which happens for 2LSB sums over many
    /// rational clip vertices. We now take a 64+-bit integer quotient and rescale by 2^-k.
    pub fn to_f64(&self) -> f64 {
        if self.num.is_zero() {
            return 0.0;
        }
        let bn = BigInt::bit_len_mag(&self.num.limbs) as i64;
        let bd = BigInt::bit_len_mag(&self.den.limbs) as i64;
        if bn <= 1000 && bd <= 1000 {
            return self.num.to_f64() / self.den.to_f64();
        }
        // q = floor(|num| * 2^k / den) has ~64..66 significant bits; value = q * 2^-k
        let k = 64 + bd - bn;
        let (n_sh, d_sh) = if k >= 0 {
            (BigInt::shl_mag(&self.num.limbs, k as usize), self.den.limbs.clone())
        } else {
            (self.num.limbs.clone(), BigInt::shl_mag(&self.den.limbs, (-k) as usize))
        };
        let (q, _) = BigInt::div_rem_mag(&n_sh, &d_sh);
        let mut v = BigInt { neg: false, limbs: q }.to_f64();
        let mut e = -k;
        while e > 1000 {
            v *= 2f64.powi(1000);
            e -= 1000;
        }
        while e < -1000 {
            v *= 2f64.powi(-1000);
            e += 1000;
        }
        v *= 2f64.powi(e as i32);
        if self.num.is_neg() { -v } else { v }
    }

    pub fn as_dec_pair(&self) -> [String; 2] {
        [self.num.to_dec_string(), self.den.to_dec_string()]
    }
}

impl Ord for BigRat {
    fn cmp(&self, other: &Self) -> Ordering {
        (&self.num * &other.den).cmp(&(&other.num * &self.den))
    }
}

impl PartialOrd for BigRat {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Neg for &BigRat {
    type Output = BigRat;
    fn neg(self) -> BigRat {
        BigRat { num: -&self.num, den: self.den.clone() }
    }
}

impl Add for &BigRat {
    type Output = BigRat;
    fn add(self, rhs: &BigRat) -> BigRat {
        if self.is_zero() {
            return rhs.clone();
        }
        if rhs.is_zero() {
            return self.clone();
        }
        let num = &(&self.num * &rhs.den) + &(&rhs.num * &self.den);
        let den = &self.den * &rhs.den;
        BigRat::new(num, den)
    }
}

impl Sub for &BigRat {
    type Output = BigRat;
    fn sub(self, rhs: &BigRat) -> BigRat {
        self + &(-rhs)
    }
}

impl Mul for &BigRat {
    type Output = BigRat;
    fn mul(self, rhs: &BigRat) -> BigRat {
        if self.is_zero() || rhs.is_zero() {
            return BigRat::zero();
        }
        BigRat::new(&self.num * &rhs.num, &self.den * &rhs.den)
    }
}

impl Div for &BigRat {
    type Output = BigRat;
    fn div(self, rhs: &BigRat) -> BigRat {
        assert!(!rhs.is_zero(), "BigRat division by zero");
        BigRat::new(&self.num * &rhs.den, &self.den * &rhs.num)
    }
}
