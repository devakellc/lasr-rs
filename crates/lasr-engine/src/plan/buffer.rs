//! The buffer of a run (EN-15).

use super::PlanError;

/// What is added to the need of a stage, as a part of the cell that it asks
/// for: a point exactly at the end of the need can lie beyond it in `f64`,
/// and the cell of a point is found within 10⁻⁶ of a cell (DM-29).
const TOLERANCE: f64 = 2e-6;

/// How far beyond the core of a chunk a stage that cannot stream reads.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Need {
    /// The distance; 0 for a stage that reads no point of a buffer.
    pub distance: f64,
    /// The size of the cells that ask for it; 0 when no cell does.
    pub cell: f64,
}

/// Adds to the need of each stage that of the stage whose product it takes, which
/// `connection` gives by its place, always an earlier one: a raster of 1 m made of a
/// triangulation needs what both need (ST-10). `None` is a stage without a need of its
/// own.
pub fn add_up(own: &[Option<Need>], connection: impl Fn(usize) -> Option<usize>) -> Vec<Need> {
    let none = Need {
        distance: 0.0,
        cell: 0.0,
    };
    let mut all: Vec<Need> = Vec::with_capacity(own.len());
    for (stage, own) in own.iter().enumerate() {
        let from = connection(stage).and_then(|from| all.get(from)).copied();
        let (own, from) = (own.unwrap_or(none), from.unwrap_or(none));
        all.push(Need {
            distance: own.distance + from.distance,
            cell: own.cell + from.cell,
        });
    }
    all
}

/// How far from the edge of what a chunk reads the points can be wrong that each stage
/// gets: the sum of the needs of the earlier stages that change or remove points by
/// their neighbours, which `judges` tells by their places (D344). It is a part of the
/// need of the stage, so that the buffer of a run has it in it (D339).
pub fn judged(own: &[Option<Need>], judges: impl Fn(usize) -> bool) -> Vec<f64> {
    let mut sum = 0.0;
    let own = own.iter().enumerate();
    own.map(|(stage, own)| {
        let before = sum;
        if let Some(own) = own.filter(|_| judges(stage)) {
            sum += own.distance + TOLERANCE * own.cell;
        }
        before
    })
    .collect()
}

/// The buffer of a run (EN-15).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Buffer {
    width: f64,
    reach: f64,
}

impl Buffer {
    /// No buffer: that of a run with `independent_files`, whatever its stages
    /// need.
    pub const NONE: Self = Self {
        width: 0.0,
        reach: 0.0,
    };

    /// The buffer of a run for which the user asked for `asked` and whose
    /// stages that cannot stream have these needs.
    ///
    /// # Errors
    ///
    /// A number that is negative or not finite.
    pub fn new(asked: f64, needs: impl IntoIterator<Item = Need>) -> Result<Self, PlanError> {
        let valid = |v: f64| v >= 0.0 && v.is_finite();
        let mut buffer = Self {
            width: asked,
            reach: asked,
        };
        let mut all_valid = valid(asked);
        for Need { distance, cell } in needs {
            all_valid &= valid(distance) && valid(cell);
            if distance > 0.0 {
                buffer.width = buffer.width.max(distance);
                buffer.reach = buffer.reach.max(distance + TOLERANCE * cell);
            }
        }
        if all_valid && valid(buffer.reach) {
            Ok(buffer)
        } else {
            Err(PlanError::Buffer)
        }
    }

    /// The buffer as a number: what the cells of a raster are counted from
    /// (DM-30), and what decides which chunks there are and their names
    /// (DM-18, DM-19).
    pub fn width(&self) -> f64 {
        self.width
    }

    /// How far beyond the core region points are kept (DM-23): the width, and
    /// the tolerance of the need when that is more.
    pub fn reach(&self) -> f64 {
        self.reach
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_add_up_along_connections() {
        let need = |distance, cell| Need { distance, cell };
        // 1 and 2 take from 0, 4 from 2; 3 stands alone.
        let own = [
            Some(need(20.0, 0.0)),
            Some(need(1.0, 1.0)),
            None,
            Some(need(3.0, 0.0)),
            Some(need(4.0, 2.0)),
        ];
        let from = [None, Some(0), Some(0), None, Some(2)];
        let all = add_up(&own, |stage| from[stage]);
        let expected = [
            (20.0, 0.0),
            (21.0, 1.0),
            (20.0, 0.0),
            (3.0, 0.0),
            (24.0, 2.0),
        ];
        assert_eq!(all, expected.map(|(distance, cell)| need(distance, cell)));
        assert_eq!(Buffer::new(0.0, all).unwrap().width(), 24.0);
    }

    #[test]
    fn needs_of_earlier_judges_are_summed() {
        let need = |distance, cell| Some(Need { distance, cell });
        let own = [need(1.0, 0.0), need(20.0, 0.0), None, need(4.0, 2.0), None];
        // The second is a triangulation, which changes no point.
        let all = judged(&own, |stage| stage != 1);
        assert_eq!(all, [0.0, 1.0, 1.0, 1.0, 5.0 + 4e-6]);
    }

    #[test]
    fn the_largest_need_with_its_tolerance_or_what_was_asked_for() {
        let of = |asked, needs: &[(f64, f64)]| {
            let needs = needs
                .iter()
                .map(|&(distance, cell)| Need { distance, cell });
            Buffer::new(asked, needs).map(|b| (b.width(), b.reach()))
        };
        assert_eq!(of(0.0, &[]), Ok((0.0, 0.0)));
        assert_eq!(of(5.0, &[]), Ok((5.0, 5.0)));
        // No need, no tolerance: a chunk by file then reads no other source.
        assert_eq!(of(0.0, &[(0.0, 10.0)]), Ok((0.0, 0.0)));
        assert_eq!(of(0.0, &[(10.0, 10.0)]), Ok((10.0, 10.0 + 2e-5)));
        assert_eq!(of(10.0, &[(10.0, 10.0)]), Ok((10.0, 10.0 + 2e-5)));
        assert_eq!(of(11.0, &[(10.0, 10.0)]), Ok((11.0, 11.0)));
        assert_eq!(
            of(1.0, &[(2.0, 2.0), (3.0, 1.0), (1.0, 5.0)]),
            Ok((3.0, 3.0 + 2e-6))
        );
        for (asked, need) in [
            (-1.0, (0.0, 0.0)),
            (f64::NAN, (0.0, 0.0)),
            (f64::INFINITY, (0.0, 0.0)),
            (0.0, (f64::NAN, 1.0)),
            (0.0, (1.0, -1.0)),
            (0.0, (f64::MAX, f64::MAX)),
        ] {
            assert_eq!(
                of(asked, &[need]),
                Err(PlanError::Buffer),
                "{asked} {need:?}"
            );
        }
    }
}
