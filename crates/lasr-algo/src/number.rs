//! The numbers of filters and metrics.
//!
//! lasR reads them with `std::stod`, `std::stof` and `sscanf`, which stop at
//! the first character that is not part of a number and ignore the rest: it
//! reads `805 & Z < 810` as 805 and drops the second condition without a
//! word. Here the whole text is the number, or it is an error (V151, OQ-80,
//! OQ-23).

/// What [`f64`](fn@f64) reads, in words.
pub(crate) const KIND: &str = "a decimal number";

/// A decimal number, or an infinity written `inf` (R writes `Inf`); `None`
/// for any other text, for "not a number", which no comparison is about, and
/// for a number too large for an `f64`, which lasR refuses too.
pub(crate) fn f64(text: &str) -> Option<f64> {
    let value: f64 = text.parse().ok()?;
    let digits = text.bytes().any(|b| b.is_ascii_digit());
    (!value.is_nan() && !(value.is_infinite() && digits)).then_some(value)
}

/// As [`f64`](fn@f64), rounded once from the text to an `f32`, as `stof`
/// and `sscanf` do.
pub(crate) fn f32(text: &str) -> Option<f32> {
    let value: f32 = text.parse().ok()?;
    let digits = text.bytes().any(|b| b.is_ascii_digit());
    (!value.is_nan() && !(value.is_infinite() && digits)).then_some(value)
}

/// A whole number written in digits alone; one too large is the largest.
pub(crate) fn whole(text: &str) -> Option<u64> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    digits.then(|| text.parse().unwrap_or(u64::MAX))
}

/// Writes a number so that it reads back as itself, in few characters
/// whatever its size.
pub(crate) fn show(value: f64) -> String {
    let size = value.abs();
    if size == 0.0 || (1e-5..1e16).contains(&size) || value.is_infinite() {
        format!("{value}")
    } else {
        format!("{value:e}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_are_whole_texts() {
        for (text, value) in [
            ("805", 805.0),
            ("-1.5", -1.5),
            ("+5", 5.0),
            (".5e3", 500.0),
            ("5.", 5.0),
            ("1E-3", 0.001),
            ("inf", f64::INFINITY),
            ("-Inf", f64::NEG_INFINITY),
        ] {
            assert_eq!(super::f64(text), Some(value), "{text}");
        }
        for text in [
            "", " 5", "5 ", "805m", "805,5", "0x320", "nan", "NaN", "1e999", "1_000", "5 6", "Z",
        ] {
            assert_eq!(super::f64(text), None, "{text}");
            assert_eq!(super::f32(text), None, "{text}");
        }
        assert_eq!(super::f32("1e39"), None);
        // One rounding: through an f64 this number would round down.
        let halfway = "1.00000005960464477540";
        assert_eq!(super::f32(halfway), Some(1.000_000_1));
        assert_eq!(halfway.parse::<f64>().map(|v| v as f32), Ok(1.0));
    }

    #[test]
    fn whole_numbers_are_digits() {
        assert_eq!(whole("007"), Some(7));
        assert_eq!(whole("99999999999999999999999"), Some(u64::MAX));
        for text in ["", "+5", "-1", "1.5", "5x", "1e3", " 5"] {
            assert_eq!(whole(text), None, "{text}");
        }
    }

    #[test]
    fn a_shown_number_reads_back() {
        for value in [
            0.0,
            5.0,
            -805.82,
            1e-300,
            f64::MAX,
            f64::MIN_POSITIVE,
            0.1 + 0.2,
            1e15 + 0.5,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ] {
            let text = show(value);
            assert_eq!(super::f64(&text), Some(value), "{text}");
            assert!(text.len() <= 26, "{text}");
        }
    }
}
