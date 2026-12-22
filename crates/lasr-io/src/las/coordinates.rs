//! Coordinates read into the scale and offset of a chunk (DM-14): the stored
//! integers of a source whose scale or offset differ from those of the
//! chunk become `round((offset + scale × stored − offset') / scale')`, halves
//! away from zero. When the scales are equal and the offsets differ by a
//! whole number of steps of the scale, that is the stored integer moved by
//! that number, exact; otherwise each value is computed, and the source
//! gives one warning. A value that does not fit in `i32` is an error that
//! names the source. A coordinate read into its own scale and offset is the
//! stored integer, unchanged (DM-15).

use lasr_core::attribute::Scaling;

/// How far the offsets may be from a whole number of steps of the scale, in
/// steps, for the conversion to be exact: the error of the `f64` arithmetic
/// on offsets of real files (an offset of 0.03 is 2.9999999999999996 steps
/// of 0.01), far below what any real offset differs by.
const WHOLE: f64 = 1e-6;

/// How the stored coordinates of one axis of a source become those of a
/// chunk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Conversion {
    /// The same scale and offset: unchanged.
    Same,
    /// The same scale, offsets a whole number of steps apart: the stored
    /// integer plus this number, exact.
    Shift(i64),
    /// Anything else: each value computed and rounded.
    Rescale {
        /// The scale and offset of the source.
        from: Scaling,
        /// Those of the chunk.
        to: Scaling,
    },
}

/// A value that does not fit in the chunk's coordinates: the coordinate it
/// stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct OutOfRange {
    pub(crate) coordinate: f64,
}

impl Conversion {
    /// The conversion from the scale and offset `from` to `to`.
    pub(crate) fn new(from: Scaling, to: Scaling) -> Self {
        if from == to {
            return Self::Same;
        }
        if from.scale() == to.scale() {
            let steps = (from.offset() - to.offset()) / from.scale();
            let whole = steps.round();
            if (steps - whole).abs() <= WHOLE && whole.abs() < 2f64.powi(53) {
                // A whole number below 2^53: exact as an integer.
                return Self::Shift(whole as i64);
            }
        }
        Self::Rescale { from, to }
    }

    /// Whether the conversion loses nothing: the source gives a warning
    /// otherwise.
    pub(crate) fn is_exact(self) -> bool {
        !matches!(self, Self::Rescale { .. })
    }

    /// Converts stored integers in place.
    pub(crate) fn apply(self, values: &mut [i32]) -> Result<(), OutOfRange> {
        match self {
            Self::Same => Ok(()),
            Self::Shift(k) => {
                for v in values {
                    let moved = i64::from(*v) + k;
                    *v = i32::try_from(moved).map_err(|_| OutOfRange {
                        // As the source gives it, the value the chunk cannot
                        // hold.
                        coordinate: moved as f64,
                    })?;
                }
                Ok(())
            }
            Self::Rescale { from, to } => {
                for v in values {
                    let coordinate = from.coordinate(*v);
                    *v = to.stored(coordinate).ok_or(OutOfRange { coordinate })?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(scale: f64, offset: f64) -> Scaling {
        Scaling::new(scale, offset).unwrap()
    }

    #[test]
    fn the_same_scaling_changes_nothing() {
        let c = Conversion::new(s(0.01, 5.0), s(0.01, 5.0));
        assert_eq!(c, Conversion::Same);
        let mut v = [i32::MIN, -1, 0, 1, i32::MAX];
        c.apply(&mut v).unwrap();
        assert_eq!(v, [i32::MIN, -1, 0, 1, i32::MAX]);
    }

    #[test]
    fn offsets_whole_steps_apart_are_a_shift() {
        // 0.03 is not three times 0.01 in binary, but it is meant to be.
        let c = Conversion::new(s(0.01, 0.03), s(0.01, 0.0));
        assert_eq!(c, Conversion::Shift(3));
        assert!(c.is_exact());
        let c = Conversion::new(s(0.001, 500_000.0), s(0.001, 499_999.5));
        assert_eq!(c, Conversion::Shift(500));
        let mut v = [0, -500, 7];
        c.apply(&mut v).unwrap();
        assert_eq!(v, [500, 0, 507]);
        // Beyond i32: the coordinate of the stored value is named.
        let mut v = [i32::MAX - 499, i32::MAX - 500];
        let e = c.apply(&mut v).unwrap_err();
        assert_eq!(e.coordinate, f64::from(i32::MAX) + 1.0);
        // The shift is the formula of DM-14 wherever both are defined.
        let (from, to) = (s(0.01, 0.03), s(0.01, 0.0));
        for stored in [i32::MIN, -12345, -1, 0, 1, 99, 1 << 20, i32::MAX - 3] {
            let mut v = [stored];
            Conversion::new(from, to).apply(&mut v).unwrap();
            assert_eq!(Some(v[0]), to.stored(from.coordinate(stored)), "{stored}");
        }
    }

    #[test]
    fn other_scalings_are_rounded_halves_away_from_zero() {
        // Scales that binary holds exactly: halves fall on whole steps.
        let c = Conversion::new(s(0.25, 0.0), s(0.5, 0.0));
        assert!(!c.is_exact());
        let mut v = [1, -1, 2, -2, 3, -3, 1234];
        c.apply(&mut v).unwrap();
        assert_eq!(v, [1, -1, 1, -1, 2, -2, 617]);
        let c = Conversion::new(s(0.01, 0.0), s(0.01, 0.005));
        assert!(!c.is_exact());
        // Finer: values beyond i32 are refused.
        let c = Conversion::new(s(0.01, 0.0), s(0.0001, 0.0));
        let mut v = [100, i32::MAX];
        let e = c.apply(&mut v).unwrap_err();
        assert_eq!(e.coordinate, s(0.01, 0.0).coordinate(i32::MAX));
    }
}
