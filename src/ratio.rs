//! Exact rational numbers, deterministic counters, and Python-compatible float formatting.

use std::fmt;
use std::ops::Mul;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ratio {
    pub num: i64,
    pub den: i64,
}

impl Ratio {
    pub fn new(num: i64, den: i64) -> Self {
        assert!(den != 0, "denominator cannot be zero");
        if num == 0 {
            return Self { num: 0, den: 1 };
        }
        let mut n = num as i128;
        let mut d = den as i128;
        if d < 0 {
            n = -n;
            d = -d;
        }
        let g = gcd(n.unsigned_abs(), d.unsigned_abs()) as i128;
        let rn = (n / g).clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        let rd = (d / g).clamp(1, i64::MAX as i128) as i64;
        Self { num: rn, den: rd }
    }

    pub const fn zero() -> Self {
        Self { num: 0, den: 1 }
    }

    pub const fn from_int(n: i64) -> Self {
        Self { num: n, den: 1 }
    }

    pub const fn is_zero(&self) -> bool {
        self.num == 0
    }

    pub fn as_f64(&self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// Parse ffprobe rate tokens like `"30000/1001"`, `"25"`, `"29.97"`, `"0/0"`.
    pub fn parse_ffprobe(value: Option<&str>) -> Self {
        let Some(raw) = value.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::zero();
        };
        if let Some((a, b)) = raw.split_once('/') {
            let Ok(num) = a.trim().parse::<i64>() else {
                return Self::zero();
            };
            let Ok(den) = b.trim().parse::<i64>() else {
                return Self::zero();
            };
            if den == 0 {
                return Self::zero();
            }
            return Self::new(num, den);
        }
        if let Ok(n) = raw.parse::<i64>() {
            return Self::from_int(n);
        }
        if let Some((whole, frac)) = raw.split_once('.') {
            if !frac.is_empty() && frac.bytes().all(|b| b.is_ascii_digit()) {
                if let (Ok(w), Ok(f)) = (whole.parse::<i64>(), frac.parse::<i64>()) {
                    if let Some(scale) = 10_i64.checked_pow(frac.len() as u32) {
                        if let Some(combined) = w
                            .unsigned_abs()
                            .checked_mul(scale as u64)
                            .and_then(|v| v.checked_add(f as u64))
                            .and_then(|v| i64::try_from(v).ok())
                        {
                            let sign: i64 = if raw.starts_with('-') { -1 } else { 1 };
                            return Self::new(sign.saturating_mul(combined), scale)
                                .limit_denominator(1_000_000);
                        }
                    }
                }
            }
        }
        match raw.parse::<f64>() {
            Ok(v) if v.is_finite() => Self::from_f64_limited(v, 1_000_000),
            _ => Self::zero(),
        }
    }

    fn from_f64_limited(val: f64, max_den: i64) -> Self {
        if val == 0.0 || !val.is_finite() {
            return Self::zero();
        }
        let sign = if val < 0.0 { -1 } else { 1 };
        let x = val.abs();
        if x >= i64::MAX as f64 {
            return Self::from_int(sign * i64::MAX);
        }
        let mut p0: i64 = 0;
        let mut q0: i64 = 1;
        let mut p1: i64 = 1;
        let mut q1: i64 = 0;
        let mut rem = x;
        for _ in 0..64 {
            let a = rem.floor() as i64;
            let q2 = q0.saturating_add(a.saturating_mul(q1));
            if q2 > max_den {
                let k = (max_den - q0) / q1.max(1);
                let bound_p = p0.saturating_add(k.saturating_mul(p1));
                let bound_q = q0.saturating_add(k.saturating_mul(q1));
                let err_bound = (x - bound_p as f64 / bound_q as f64).abs();
                let err_prev = (x - p1 as f64 / q1 as f64).abs();
                return if err_bound < err_prev {
                    Self::new(sign.saturating_mul(bound_p), bound_q)
                } else {
                    Self::new(sign.saturating_mul(p1), q1)
                };
            }
            let p2 = p0.saturating_add(a.saturating_mul(p1));
            p0 = p1;
            q0 = q1;
            p1 = p2;
            q1 = q2;
            let frac = rem - a as f64;
            if frac < 1e-12 {
                break;
            }
            rem = 1.0 / frac;
        }
        Self::new(sign * p1, q1)
    }

    pub fn limit_denominator(self, max_den: i64) -> Self {
        if self.den <= max_den {
            return self;
        }
        Self::from_f64_limited(self.as_f64(), max_den)
    }
}

impl Mul for Ratio {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self::Output {
        let g1 = gcd(
            self.num.unsigned_abs() as u128,
            rhs.den.unsigned_abs() as u128,
        ) as i128;
        let g2 = gcd(
            rhs.num.unsigned_abs() as u128,
            self.den.unsigned_abs() as u128,
        ) as i128;
        let num = (self.num as i128 / g1) * (rhs.num as i128 / g2);
        let den = (self.den as i128 / g2) * (rhs.den as i128 / g1);
        let g = gcd(num.unsigned_abs(), den.unsigned_abs()) as i128;
        Self::new(
            (num / g).clamp(i64::MIN as i128, i64::MAX as i128) as i64,
            (den / g).clamp(1, i64::MAX as i128) as i64,
        )
    }
}

impl fmt::Display for Ratio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.den == 1 {
            write!(f, "{}", self.num)
        } else {
            write!(f, "{}/{}", self.num, self.den)
        }
    }
}

fn gcd(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = b;
        b = a % b;
        a = t;
    }
    a
}

/// Round to `digits` decimal places using ties-to-even (matching Python `round()`).
pub fn round_digits(val: f64, digits: i32) -> f64 {
    if !val.is_finite() {
        return val;
    }
    let scale = 10_f64.powi(digits);
    let rounded = (val * scale).round_ties_even() / scale;
    if rounded == 0.0 {
        0.0
    } else {
        rounded
    }
}

pub fn round_i64(val: f64) -> i64 {
    val.round_ties_even() as i64
}

pub fn round_usize(val: f64) -> usize {
    val.round_ties_even().max(0.0) as usize
}

/// Format a float with Python's `{val:.<prec>g}` general format specifier.
pub fn format_g(val: f64, prec: usize) -> String {
    let p = prec.max(1);
    if val == 0.0 {
        return "0".to_string();
    }
    if !val.is_finite() {
        return val.to_string();
    }
    let abs = val.abs();
    // Match Python's %g: scientific notation if exp < -4 or exp >= p (after rounding).
    let sci = format!("{:.*e}", p - 1, abs);
    let (mantissa, exp_str) = sci.split_once('e').unwrap_or((&sci, "0"));
    let exp: i32 = exp_str.parse().unwrap_or(0);
    let sign = if val.is_sign_negative() { "-" } else { "" };

    if exp < -4 || exp >= p as i32 {
        let trimmed = trim_decimal_zeros(mantissa);
        let exp_sign = if exp >= 0 { "+" } else { "-" };
        format!("{sign}{trimmed}e{exp_sign}{:02}", exp.abs())
    } else {
        let frac_digits = ((p as i32) - 1 - exp).max(0) as usize;
        let fixed = format!("{:.*}", frac_digits, abs);
        let trimmed = trim_decimal_zeros(&fixed);
        format!("{sign}{trimmed}")
    }
}

fn trim_decimal_zeros(s: &str) -> String {
    if !s.contains('.') {
        return s.to_string();
    }
    let trimmed = s.trim_end_matches('0').trim_end_matches('.');
    trimmed.to_string()
}

/// Linear-interpolated percentile matching `numpy.percentile` / `numpy.median`.
pub fn percentile(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let n = sorted.len();
    if n == 1 {
        return sorted[0];
    }
    let pos = (p / 100.0) * (n - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

pub fn median(values: &[f64]) -> f64 {
    percentile(values, 50.0)
}

/// Insertion-ordered frequency counter matching Python's `collections.Counter.most_common()`.
pub fn count_ordered<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<(T, usize)> {
    let mut counts: Vec<(T, usize)> = Vec::new();
    for item in items {
        if let Some(entry) = counts.iter_mut().find(|(k, _)| *k == item) {
            entry.1 += 1;
        } else {
            counts.push((item, 1));
        }
    }
    counts
}

pub fn most_common_ordered<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<(T, usize)> {
    let mut counts = count_ordered(items);
    // Rust's slice::sort_by is stable, matching Python Counter.most_common() tie-breaking.
    counts.sort_by_key(|a| std::cmp::Reverse(a.1));
    counts
}
