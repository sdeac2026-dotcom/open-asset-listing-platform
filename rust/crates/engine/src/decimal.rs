//! Exact fixed-point decimal arithmetic for monetary quantities.
//!
//! Hard rules (see ADR-003):
//! - No floating point anywhere in the trading path.
//! - All operations are checked; overflow is an error, never a panic.
//! - Serialization is canonical: a `Decimal` always round-trips through the
//!   exact same string, with the full fractional digits of its scale.
//! - `i128` mantissa supports values up to ~1.7e38, which covers a
//!   100,000,000-unit asset at 18 decimals with orders of magnitude of headroom.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;

pub const MAX_SCALE: u8 = 18;

const POW10: [i128; 19] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
];

#[derive(Clone, Copy, Debug)]
pub struct Decimal {
    /// Signed integer mantissa. `value = mantissa * 10^-scale`.
    pub mantissa: i128,
    /// Number of fractional digits, 0..=18.
    pub scale: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecimalError {
    ScaleTooLarge,
    InvalidFormat,
    Overflow,
    DivideByZero,
}

impl fmt::Display for DecimalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            DecimalError::ScaleTooLarge => "scale exceeds 18 digits",
            DecimalError::InvalidFormat => "not a canonical decimal string",
            DecimalError::Overflow => "arithmetic overflow",
            DecimalError::DivideByZero => "division by zero",
        };
        f.write_str(s)
    }
}

pub type DecResult = Result<Decimal, DecimalError>;

impl Decimal {
    pub const fn new(mantissa: i128, scale: u8) -> Result<Decimal, DecimalError> {
        if scale > MAX_SCALE {
            return Err(DecimalError::ScaleTooLarge);
        }
        Ok(Decimal { mantissa, scale })
    }

    pub const fn zero() -> Decimal {
        Decimal {
            mantissa: 0,
            scale: 0,
        }
    }

    pub const fn from_i64(v: i64) -> Decimal {
        Decimal {
            mantissa: v as i128,
            scale: 0,
        }
    }

    pub fn pow10(scale: u8) -> i128 {
        POW10[scale as usize]
    }

    pub fn is_zero(&self) -> bool {
        self.mantissa == 0
    }

    pub fn is_positive(&self) -> bool {
        self.mantissa > 0
    }

    pub fn is_negative(&self) -> bool {
        self.mantissa < 0
    }

    pub fn signum(&self) -> i32 {
        match self.mantissa.signum() {
            -1 => -1,
            0 => 0,
            _ => 1,
        }
    }

    /// Parse a plain decimal string: `-?digits(.digits)?`.
    /// Rejects exponents, whitespace, `+` signs, and empty fractions.
    pub fn parse(s: &str) -> Result<Decimal, DecimalError> {
        let s = s.as_bytes();
        if s.is_empty() {
            return Err(DecimalError::InvalidFormat);
        }
        let (neg, rest) = if s[0] == b'-' {
            (true, &s[1..])
        } else {
            (false, s)
        };
        if rest.is_empty() {
            return Err(DecimalError::InvalidFormat);
        }
        // Split integer and fraction parts on a single optional dot.
        let dot = rest.iter().position(|&c| c == b'.');
        let (int_part, frac_part): (&[u8], &[u8]) = match dot {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, &[]),
        };
        if int_part.iter().any(|c| !c.is_ascii_digit()) || int_part.is_empty() {
            return Err(DecimalError::InvalidFormat);
        }
        if dot.is_some() && frac_part.is_empty() {
            // A trailing dot with no fraction digits is invalid.
            return Err(DecimalError::InvalidFormat);
        }
        if frac_part.iter().any(|c| !c.is_ascii_digit()) {
            return Err(DecimalError::InvalidFormat);
        }
        if frac_part.len() > MAX_SCALE as usize {
            return Err(DecimalError::ScaleTooLarge);
        }
        let mut mantissa: i128 = 0;
        for &c in int_part.iter().chain(frac_part.iter()) {
            mantissa = mantissa
                .checked_mul(10)
                .and_then(|m| m.checked_add((c - b'0') as i128))
                .ok_or(DecimalError::Overflow)?;
        }
        let scale = frac_part.len() as u8;
        Ok(Decimal {
            mantissa: if neg { -mantissa } else { mantissa },
            scale,
        })
    }

    /// Rescale to exactly `target` digits. Scaling up is exact; scaling down
    /// rounds half-up (away from zero for negatives) and is only used where a
    /// documented rounding point exists (fee presentation).
    pub fn with_scale(&self, target: u8) -> Result<Decimal, DecimalError> {
        if target > MAX_SCALE {
            return Err(DecimalError::ScaleTooLarge);
        }
        if target == self.scale {
            return Ok(*self);
        }
        if target > self.scale {
            let factor = POW10[(target - self.scale) as usize];
            let m = self
                .mantissa
                .checked_mul(factor)
                .ok_or(DecimalError::Overflow)?;
            Ok(Decimal {
                mantissa: m,
                scale: target,
            })
        } else {
            let drop = (self.scale - target) as usize;
            let factor = POW10[drop];
            let half = factor / 2;
            let q = self.mantissa / factor;
            let r = self.mantissa % factor;
            // half-up on magnitude
            let mag_adjust = if self.mantissa < 0 {
                if -r >= half {
                    -1
                } else {
                    0
                }
            } else if r >= half {
                1
            } else {
                0
            };
            Ok(Decimal {
                mantissa: q + mag_adjust,
                scale: target,
            })
        }
    }

    /// Exact alignment to the larger of the two scales.
    fn align(a: &Decimal, b: &Decimal) -> Result<(i128, i128, u8), DecimalError> {
        let scale = a.scale.max(b.scale);
        let am = a.with_scale(scale)?.mantissa;
        let bm = b.with_scale(scale)?.mantissa;
        Ok((am, bm, scale))
    }

    pub fn checked_add(&self, other: &Decimal) -> DecResult {
        let (am, bm, scale) = Decimal::align(self, other)?;
        let m = am.checked_add(bm).ok_or(DecimalError::Overflow)?;
        Ok(Decimal { mantissa: m, scale })
    }

    pub fn checked_sub(&self, other: &Decimal) -> DecResult {
        let (am, bm, scale) = Decimal::align(self, other)?;
        let m = am.checked_sub(bm).ok_or(DecimalError::Overflow)?;
        Ok(Decimal { mantissa: m, scale })
    }

    /// Multiply: result scale is the sum of operand scales (capped at 18,
    /// which config validation enforces up front for price*quantity paths).
    pub fn checked_mul(&self, other: &Decimal) -> DecResult {
        let scale = self.scale + other.scale;
        if scale > MAX_SCALE {
            return Err(DecimalError::ScaleTooLarge);
        }
        let m = self
            .mantissa
            .checked_mul(other.mantissa)
            .ok_or(DecimalError::Overflow)?;
        Ok(Decimal { mantissa: m, scale })
    }

    /// Multiply by an integer basis-point value, rounding half-up, keeping
    /// this decimal's scale. Used for fee computation.
    pub fn mul_bps(&self, bps: u32) -> DecResult {
        let m = self
            .mantissa
            .checked_mul(bps as i128)
            .ok_or(DecimalError::Overflow)?;
        let (q, r) = (m / 10_000, m % 10_000);
        let mag_r = r.abs();
        let half_up = if mag_r * 2 >= 10_000 {
            q + m.signum()
        } else {
            q
        };
        Ok(Decimal {
            mantissa: half_up,
            scale: self.scale,
        })
    }

    /// Total notional value of `qty` at `self` price, presented at `scale`.
    pub fn notional(&self, qty: &Decimal) -> DecResult {
        self.checked_mul(qty)
    }

    pub fn abs(&self) -> Decimal {
        Decimal {
            mantissa: self.mantissa.abs(),
            scale: self.scale,
        }
    }

    pub fn checked_neg(&self) -> DecResult {
        let m = self.mantissa.checked_neg().ok_or(DecimalError::Overflow)?;
        Ok(Decimal {
            mantissa: m,
            scale: self.scale,
        })
    }

    /// Canonical string: sign, integer digits, exactly `scale` fraction digits.
    pub fn to_canonical(&self) -> String {
        let m = self.mantissa;
        let neg = m < 0;
        let mag = m.unsigned_abs().to_string();
        let scale = self.scale as usize;
        let mut out = String::with_capacity(mag.len() + scale + 2);
        if neg {
            out.push('-');
        }
        if scale == 0 {
            out.push_str(&mag);
        } else if mag.len() <= scale {
            out.push_str("0.");
            for _ in 0..(scale - mag.len()) {
                out.push('0');
            }
            out.push_str(&mag);
        } else {
            let split = mag.len() - scale;
            out.push_str(&mag[..split]);
            out.push('.');
            out.push_str(&mag[split..]);
        }
        out
    }
}

impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_canonical())
    }
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Decimal {}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Decimal {
    fn cmp(&self, other: &Self) -> Ordering {
        if self.scale == other.scale {
            return self.mantissa.cmp(&other.mantissa);
        }
        // Exact alignment path: no overflow is possible within the
        // documented magnitudes; checked math keeps this honest regardless.
        if self.scale + other.scale <= MAX_SCALE {
            let scale = self.scale.max(other.scale);
            if let (Ok(a), Ok(b)) = (self.with_scale(scale), other.with_scale(scale)) {
                return a.mantissa.cmp(&b.mantissa);
            }
        }
        // Cross-multiplication fallback (unreachable under documented
        // magnitude bounds; panic-free and total in the general case).
        let l = self.mantissa.checked_mul(POW10[other.scale as usize]);
        let r = other.mantissa.checked_mul(POW10[self.scale as usize]);
        match (l, r) {
            (Some(a), Some(b)) => a.cmp(&b),
            (None, Some(_)) => self.mantissa.signum().cmp(&0),
            (Some(_), None) => 0.cmp(&other.mantissa.signum()),
            (None, None) => self.mantissa.signum().cmp(&other.mantissa.signum()),
        }
    }
}

impl Serialize for Decimal {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_canonical())
    }
}

impl<'de> Deserialize<'de> for Decimal {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
        let s = String::deserialize(deserializer)?;
        Decimal::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_canonical_roundtrip() {
        for s in ["0", "1", "1.5", "-1.5", "0.0000001", "123456789.012345678"] {
            let d = Decimal::parse(s).unwrap();
            assert_eq!(d.to_canonical(), s, "roundtrip failed for {s}");
        }
    }

    #[test]
    fn parse_rejects_junk() {
        for s in [
            "", "-", ".", "1.", "1e5", "+1", " 1", "1 ", "0x10", "1.2.3", "-.5", "1_000",
        ] {
            assert!(Decimal::parse(s).is_err(), "should reject {s:?}");
        }
    }

    #[test]
    fn scale_bounds() {
        assert!(Decimal::parse("0.123456789012345678").is_ok());
        assert_eq!(
            Decimal::parse("0.1234567890123456789").unwrap_err(),
            DecimalError::ScaleTooLarge
        );
    }

    #[test]
    fn add_sub_across_scales() {
        let a = Decimal::parse("1.5").unwrap();
        let b = Decimal::parse("2.2500").unwrap();
        let sum = a.checked_add(&b).unwrap();
        assert_eq!(sum.to_canonical(), "3.7500");
        let diff = b.checked_sub(&a).unwrap();
        assert_eq!(diff.to_canonical(), "0.7500");
    }

    #[test]
    fn compare_across_scales() {
        let a = Decimal::parse("1.5").unwrap();
        let b = Decimal::parse("1.50000").unwrap();
        assert_eq!(a, b);
        let c = Decimal::parse("1.49999").unwrap();
        assert!(c < a);
        let d = Decimal::parse("1.50001").unwrap();
        assert!(d > a);
        assert!(Decimal::parse("-0.1").unwrap() < Decimal::zero());
    }

    #[test]
    fn mul_and_bps() {
        let price = Decimal::parse("0.0950000").unwrap(); // quote scale 7
        let qty = Decimal::parse("12.0000000").unwrap(); // base scale 7
        let notional = price.notional(&qty).unwrap();
        assert_eq!(notional.to_canonical(), "1.14000000000000");
        // 10 bps taker fee on 1.14 = 0.00114, at notional scale 14
        let fee = notional.mul_bps(10).unwrap();
        assert_eq!(fee.to_canonical(), "0.00114000000000");
        // 1 bp on 0.5 = 0.0005
        let x = Decimal::parse("0.5").unwrap();
        assert_eq!(x.mul_bps(1).unwrap().to_canonical(), "0.0"); // rounds to scale 1
        let y = Decimal::parse("50.0000000").unwrap();
        assert_eq!(y.mul_bps(1).unwrap().to_canonical(), "0.0050000");
    }

    #[test]
    fn bps_half_up_boundaries() {
        // 1000 bps = 10%. 0.15 * 0.10 = 0.015 -> half-up at scale 2 -> 0.02.
        let a = Decimal::parse("0.15").unwrap();
        assert_eq!(a.mul_bps(1000).unwrap().to_canonical(), "0.02");
        // 0.14 * 0.10 = 0.014 -> rounds down.
        let b = Decimal::parse("0.14").unwrap();
        assert_eq!(b.mul_bps(1000).unwrap().to_canonical(), "0.01");
        // Negative half rounds away from zero.
        let n = Decimal::parse("-0.15").unwrap();
        assert_eq!(n.mul_bps(1000).unwrap().to_canonical(), "-0.02");
        // Exact value passes through unchanged.
        let e = Decimal::parse("0.25").unwrap();
        assert_eq!(e.mul_bps(1000).unwrap().to_canonical(), "0.03"); // 0.025 -> half-up
    }

    #[test]
    fn rescale_rounds_half_up() {
        let d = Decimal::parse("1.005").unwrap();
        assert_eq!(d.with_scale(2).unwrap().to_canonical(), "1.01");
        let d2 = Decimal::parse("1.004").unwrap();
        assert_eq!(d2.with_scale(2).unwrap().to_canonical(), "1.00");
        let d3 = Decimal::parse("-1.005").unwrap();
        assert_eq!(d3.with_scale(2).unwrap().to_canonical(), "-1.01");
        assert_eq!(
            Decimal::parse("1.5")
                .unwrap()
                .with_scale(7)
                .unwrap()
                .to_canonical(),
            "1.5000000"
        );
    }

    #[test]
    fn overflow_is_checked() {
        let big = Decimal {
            mantissa: i128::MAX / 2,
            scale: 0,
        };
        assert!(big.checked_mul(&big).is_err());
        let max = Decimal {
            mantissa: i128::MAX,
            scale: 0,
        };
        assert!(max.checked_add(&Decimal::from_i64(1)).is_err());
    }

    #[test]
    fn serde_roundtrip() {
        let d = Decimal::parse("12.340000").unwrap();
        let j = serde_json::to_string(&d).unwrap();
        assert_eq!(j, "\"12.340000\"");
        let back: Decimal = serde_json::from_str(&j).unwrap();
        assert_eq!(back, d);
        assert!(serde_json::from_str::<Decimal>("\"1.2.3\"").is_err());
    }
}
