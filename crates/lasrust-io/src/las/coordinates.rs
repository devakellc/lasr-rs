//! Coordinates read into the scale and offset of a chunk (DM-14): the stored
//! integers of a source whose scale or offset differ from those of the
//! chunk become `round((offset + scale × stored − offset') / scale')`, halves
//! away from zero. When the scales are equal and the offsets differ by a
//! whole number of steps of the scale, that is the stored integer moved by
//! that number, exact; otherwise each value is computed, and the source
//! gives one warning. A value that does not fit in `i32` is an error that
//! names the source. A coordinate read into its own scale and offset is the
//! stored integer, unchanged (DM-15).

use lasrust_core::attribute::Scaling;

/// How far the offsets `a` and `b` may be from a whole number of steps of
/// the scale, in steps, for the conversion to be exact: what the `f64`
/// arithmetic on offsets meant to be whole steps apart can be off by.
///
/// An offset and the scale are each the `f64` nearest to their decimal, and
/// the subtraction and the division each round once: together at most
/// 2ε(|a| + |b|) / scale steps, to the first order. Twice that is allowed,
/// for offsets that a program computed. It grows with the offsets and is
/// 0.00002 steps for northings of 9,400,000 in steps of 0.001; it is never
/// below 10⁻⁶ steps, which move no point by anything a scale can say, nor
/// above a hundredth of a step, so that offsets a visible part of a step
/// apart are never taken for whole ones.
fn tolerance(a: f64, b: f64, scale: f64) -> f64 {
    (4.0 * f64::EPSILON * (a.abs() + b.abs()) / scale.abs()).clamp(1e-6, 1e-2)
}

/// What converting a coordinate can add to it or take from it by rounding in
/// `f64`, as a part of the largest number met.
pub(crate) const ROUNDINGS: f64 = 8.0 * f64::EPSILON;

/// The share of the offsets in what converting a coordinate from the scale
/// and offset `from` to `to` can move it by rounding in `f64`: an offset far
/// from the points makes it large.
pub(crate) fn offsets_rounding(from: Scaling, to: Scaling) -> f64 {
    ROUNDINGS * (from.offset().abs() + to.offset().abs())
}

/// How the stored coordinates of one axis of a source become those of a
/// chunk.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Conversion {
    /// The same scale and offset: unchanged.
    Same,
    /// The same scale, offsets a whole number of steps apart: the stored
    /// integer plus this number, exact.
    Shift {
        /// The number of steps.
        steps: i64,
        /// The scale and offset of the source, which give the coordinate of
        /// a value that does not fit.
        from: Scaling,
    },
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
pub struct OutOfRange {
    /// The coordinate, as the source gives it.
    pub coordinate: f64,
}

impl Conversion {
    /// The conversion from the scale and offset `from` to `to`.
    pub fn new(from: Scaling, to: Scaling) -> Self {
        if from == to {
            return Self::Same;
        }
        if from.scale() == to.scale() {
            let steps = (from.offset() - to.offset()) / from.scale();
            let whole = steps.round();
            let tolerance = tolerance(from.offset(), to.offset(), from.scale());
            if (steps - whole).abs() <= tolerance && whole.abs() < 2f64.powi(53) {
                // A whole number below 2^53: exact as an integer.
                return Self::Shift {
                    steps: whole as i64,
                    from,
                };
            }
        }
        Self::Rescale { from, to }
    }

    /// Whether the conversion loses nothing: the source gives a warning
    /// otherwise.
    pub fn is_exact(self) -> bool {
        !matches!(self, Self::Rescale { .. })
    }

    /// The farthest a coordinate can move when it is converted to the scale
    /// and offset `to`, those this conversion was made for: `None` when it
    /// does not change at all, for the same ones; what the offsets lack of a
    /// whole number of steps for a shift; half a step of `to` otherwise.
    ///
    /// A shift that is exact on the stored integers still moves the `f64`
    /// coordinates, which two offsets round differently: fewer than eight
    /// roundings, each of a number no larger than the offsets and the
    /// coordinate together. The share of the offsets is in what this gives;
    /// that of the coordinate is for the caller to add ([`ROUNDINGS`]).
    ///
    /// [`most_moved`](Self::most_moved), which the nodes of a COPC file use,
    /// is another bound: always larger than 0 for a shift, by a part of a
    /// step that would take cells here that LASlib does not, and 0 for no
    /// change, which a cell tells from a move by rounding alone.
    pub(crate) fn moves(self, to: Scaling) -> Option<f64> {
        let (from, moved) = match self {
            Self::Same => return None,
            Self::Shift { steps, from } => {
                let lack = from.offset() - to.offset() - steps as f64 * from.scale();
                (from, lack.abs())
            }
            Self::Rescale { from, .. } => (from, to.scale().abs() / 2.0),
        };
        Some(moved + offsets_rounding(from, to))
    }

    /// The most a coordinate moves when it is converted, but for the rounding
    /// of `f64`: half a step of the chunk when it is rounded, and the part of
    /// a step that [`tolerance`] takes for none when it is shifted.
    pub(crate) fn most_moved(self) -> f64 {
        match self {
            Self::Same => 0.0,
            Self::Shift { from, .. } => 1e-2 * from.scale().abs(),
            Self::Rescale { to, .. } => 0.5 * to.scale().abs(),
        }
    }

    /// Converts stored integers in place.
    ///
    /// # Errors
    ///
    /// The first value that does not fit in `i32`; those before it are
    /// converted by then.
    pub fn apply(self, values: &mut [i32]) -> Result<(), OutOfRange> {
        match self {
            Self::Same => Ok(()),
            Self::Shift { steps, from } => {
                for v in values {
                    let moved = i64::from(*v).checked_add(steps);
                    *v = moved
                        .and_then(|m| i32::try_from(m).ok())
                        .ok_or(OutOfRange {
                            coordinate: from.coordinate(*v),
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

    /// The steps of a shift.
    fn steps(c: Conversion) -> Option<i64> {
        match c {
            Conversion::Shift { steps, .. } => Some(steps),
            _ => None,
        }
    }

    /// No conversion moves a coordinate by more than it says: offsets that
    /// are taken for whole steps apart though they are not quite, and scales
    /// that round.
    #[test]
    fn no_coordinate_moves_farther_than_said() {
        // 0.0078 of a step beside a whole number of steps, near 9 x 10^12,
        // where the tolerance is close to that.
        let shifted = (s(1.0, 9e12), s(1.0, 9e12 + 7.0078125));
        for (from, to) in [
            shifted,
            (s(0.01, 500_000.0), s(0.25, 500_000.1)),
            (s(0.01, 5.0), s(-0.7, 3.3)),
        ] {
            let c = Conversion::new(from, to);
            let mut most: f64 = 0.0;
            for i in -500..500 {
                let mut v = [i];
                c.apply(&mut v).unwrap();
                most = most.max((to.coordinate(v[0]) - from.coordinate(i)).abs());
            }
            assert!(most > 0.7 * c.most_moved(), "{c:?} moves by {most}");
            assert!(most <= c.most_moved() + 1e-9, "{c:?} moves by {most}");
        }
        assert!(steps(Conversion::new(shifted.0, shifted.1)).is_some());
        assert_eq!(Conversion::Same.most_moved(), 0.0);
    }

    /// Offsets as decimals of real files, near eastings and northings of
    /// UTM in steps of a centimetre to a tenth of a millimetre: those a
    /// whole number of steps apart are a shift by that number, whatever
    /// their size, and the shift is what the formula of DM-14 gives; those a
    /// tenth of a step or more from it are not, at any size.
    #[test]
    fn whole_steps_are_told_from_parts_of_a_step_at_any_offset() {
        // `units` tenths of a step of 10^-digits, as the decimal a file
        // would hold.
        let decimal = |tenths: i64, digits: usize| -> f64 {
            let power = 10i64.pow(digits as u32 + 1);
            format!("{}.{:0w$}", tenths / power, tenths % power, w = digits + 1)
                .parse()
                .unwrap()
        };
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = |below: i64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as i64
        };
        for (digits, base) in [
            (2, 9_400_000),
            (3, 0),
            (3, 400_000),
            (3, 5_400_000),
            (3, 9_400_000),
            (4, 400_000),
            (4, 5_400_000),
            (4, 9_400_000),
        ] {
            let scale = decimal(10, digits);
            let per_unit = 10i64.pow(digits as u32);
            for _ in 0..2000 {
                let a = base * per_unit + next(1000 * per_unit);
                let b = base * per_unit + next(1000 * per_unit);
                let from = s(scale, decimal(a * 10, digits));
                let to = s(scale, decimal(b * 10, digits));
                let c = Conversion::new(from, to);
                if a == b {
                    assert_eq!(c, Conversion::Same);
                    continue;
                }
                assert_eq!(steps(c), Some(a - b), "{from:?} {to:?}");
                let stored = next(1 << 24) as i32;
                let mut v = [stored];
                c.apply(&mut v).unwrap();
                assert_eq!(Some(v[0]), to.stored(from.coordinate(stored)));
                for tenths in 1..=9 {
                    let to = s(scale, decimal(b * 10 + tenths, digits));
                    let c = Conversion::new(from, to);
                    assert!(!c.is_exact(), "{from:?} {to:?}");
                }
            }
        }
        // Offsets so large that f64 hardly tells steps apart: still no more
        // than a hundredth of a step is taken for a whole one.
        let c = Conversion::new(s(1e-4, 1e9 + 0.000_03), s(1e-4, 1e9));
        assert!(!c.is_exact());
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
        assert_eq!(steps(c), Some(3));
        assert!(c.is_exact());
        let c = Conversion::new(s(0.001, 500_000.0), s(0.001, 499_999.5));
        assert_eq!(steps(c), Some(500));
        let mut v = [0, -500, 7];
        c.apply(&mut v).unwrap();
        assert_eq!(v, [500, 0, 507]);
        // Beyond i32: the coordinate of the stored value is named, not the
        // stored integer it would become.
        let mut v = [i32::MAX - 499, i32::MAX - 500];
        let e = c.apply(&mut v).unwrap_err();
        assert_eq!(e.coordinate, 500_000.0 + 0.001 * f64::from(i32::MAX - 499));
        let c = Conversion::new(s(0.01, 500_000.0), s(0.01, 0.0));
        let e = c.apply(&mut [2_097_483_648]).unwrap_err();
        assert_eq!(e.coordinate, 21_474_836.48);
        // Any number of steps, which a caller can give.
        for steps in [i64::MAX, i64::MIN] {
            let from = s(0.01, 0.0);
            let c = Conversion::Shift { steps, from };
            assert!(c.apply(&mut [1]).is_err() && c.apply(&mut [-1]).is_err());
        }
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
