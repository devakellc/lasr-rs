//! A cube root and an angle that are the same on every processor: those of the standard
//! library come from the system, and their last bits differ from one to another.

/// The cube root of a number from 0 to 1.
pub(super) fn cube_root(v: f64) -> f64 {
    // Also of the smallest numbers, which have fewer digits.
    const FACTOR: f64 = (1u64 << 60) as f64;
    if v == 0.0 || v.is_nan() {
        return v;
    }
    if v < f64::MIN_POSITIVE {
        return cube_root(v * FACTOR) / (1u64 << 20) as f64;
    }
    // A third of the exponent, within a tenth; each step doubles the digits.
    let mut root = f64::from_bits(v.to_bits() / 3 + 0x2A9F_7893_0000_0000);
    for _ in 0..5 {
        root -= (root - v / (root * root)) / 3.0;
    }
    root
}

/// The angle in degrees whose sine and cosine have the ratio of these two, none of them
/// negative: 0 to 90, and exact at both ends and in the middle. Not a number for two that
/// are none.
pub(super) fn degrees(sine: f64, cosine: f64) -> f64 {
    if sine > cosine {
        return 90.0 - degrees(cosine, sine);
    }
    if sine == cosine && sine > 0.0 {
        return 45.0;
    }
    // Of half the angle, three times: the tangent is below 0.1 then.
    let mut tangent = sine / cosine;
    for _ in 0..3 {
        tangent /= 1.0 + (1.0 + tangent * tangent).sqrt();
    }
    let square = tangent * tangent;
    // The series of the arc tangent; the term after it is below the last digit.
    let mut sum = 0.0;
    for n in (0..9).rev() {
        let term = 1.0 / f64::from(2 * n + 1);
        sum = term - square * sum;
    }
    8.0 * tangent * sum * (180.0 / std::f64::consts::PI)
}
