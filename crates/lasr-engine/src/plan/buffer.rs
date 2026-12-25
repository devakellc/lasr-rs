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

impl Need {
    /// The distance with its tolerance, 0 for none.
    pub fn reach(&self) -> f64 {
        match self.distance > 0.0 {
            true => self.distance + TOLERANCE * self.cell,
            false => 0.0,
        }
    }
}

/// Adds to the need of each stage the largest of the stages whose products it
/// takes, which `sources` gives by their places, always earlier ones: a raster of 1 m made of a
/// triangulation needs what both need (ST-10). A stage that changes or removes points,
/// as `changes` says, leaves the others right only where it had all that it needs: what
/// a later one needs comes on top of that too (EN-15). Of the two the larger, which
/// holds the other when the product was made of such points. `None` is a stage without
/// a need of its own.
///
/// Besides gives of each stage what the last earlier one that changes points needs, with
/// all before it: so far from the edge of what a chunk reads the points that the stage
/// gets can be wrong (D344).
pub fn add_up<S: IntoIterator<Item = usize>>(
    own: &[Option<Need>],
    sources: impl Fn(usize) -> S,
    changes: impl Fn(usize) -> bool,
) -> (Vec<Need>, Vec<Need>) {
    let none = Need {
        distance: 0.0,
        cell: 0.0,
    };
    let mut before = none;
    let mut all: Vec<Need> = Vec::with_capacity(own.len());
    let mut wrong = Vec::with_capacity(own.len());
    for (stage, own) in own.iter().enumerate() {
        let of_sources = sources(stage).into_iter().filter_map(|from| all.get(from));
        let from = of_sources.fold(none, |most, need| Need {
            distance: most.distance.max(need.distance),
            cell: most.cell.max(need.cell),
        });
        let own = own.unwrap_or(none);
        let need = Need {
            distance: own.distance + from.distance.max(before.distance),
            cell: own.cell + from.cell.max(before.cell),
        };
        wrong.push(before);
        if changes(stage) {
            before = need;
        }
        all.push(need);
    }
    (all, wrong)
}

/// The buffer of a run (EN-15).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Buffer {
    width: f64,
    reach: f64,
}

/// The advice to ask for a larger buffer than that of the run. Files that are run alone
/// exclude it (`independent_files`), so that there it is one to run them otherwise.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LargerBuffer {
    /// The buffer that the run had, of the pieces of files that are run alone.
    pub(crate) than: f64,
    pub(crate) is_alone: bool,
}

impl LargerBuffer {
    /// One larger than this.
    pub(crate) fn than(self, width: impl std::fmt::Display) -> String {
        let tail = if self.is_alone {
            ", without `independent_files`,"
        } else {
            ""
        };
        format!("a `buffer` larger than {width}{tail}")
    }
}

impl std::fmt::Display for LargerBuffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.is_alone && self.than == 0.0 {
            return f.write_str("a `buffer`, without `independent_files`,");
        }
        f.write_str(&self.than(self.than))
    }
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
        for need in needs {
            all_valid &= valid(need.distance) && valid(need.cell);
            if need.distance > 0.0 {
                buffer.width = buffer.width.max(need.distance);
                buffer.reach = buffer.reach.max(need.reach());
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

/// What a plan and a log say after the buffer of a run, of that of the pieces of files
/// that are run alone ([`Chunks::width_of_pieces`](super::Chunks::width_of_pieces)).
pub(crate) fn of_pieces(width: Option<f64>) -> String {
    let width = width.filter(|width| *width > 0.0);
    width.map_or(String::new(), |width| {
        format!(", and {width} for the pieces of a file, from that file")
    })
}

/// Whether a run has more buffer than the user asked for, 0 for none, by more than the
/// rounding of a sum.
pub(crate) fn is_raised(asked: f64, width: f64) -> bool {
    asked > 0.0 && width - asked > 1e-9 * width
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
        let (all, wrong) = add_up(&own, |stage| from[stage], |_| false);
        assert_eq!(wrong, [need(0.0, 0.0); 5]);
        let expected = [
            (20.0, 0.0),
            (21.0, 1.0),
            (20.0, 0.0),
            (3.0, 0.0),
            (24.0, 2.0),
        ];
        assert_eq!(all, expected.map(|(distance, cell)| need(distance, cell)));
        assert_eq!(Buffer::new(0.0, all).unwrap().width(), 24.0);
        // When 3 changes points, 4 needs what is right around it, whichever is farther:
        // what 3 needs, or what 2 does.
        for (of_3, of_4) in [(3.0, 24.0), (30.0, 34.0)] {
            let mut own = own;
            own[3] = Some(need(of_3, 5.0));
            let (all, wrong) = add_up(&own, |stage| from[stage], |stage| stage == 3);
            let (without, _) = add_up(&own, |stage| from[stage], |_| false);
            assert_eq!(all[..3], without[..3]);
            assert_eq!(wrong[..4], [need(0.0, 0.0); 4]);
            assert_eq!(wrong[4], need(of_3, 5.0));
            assert_eq!(all[3..], [need(of_3, 5.0), need(of_4, 7.0)]);
        }
        // 0 changes them too: 3 comes on top of it, and 1 has it once.
        let (all, wrong) = add_up(&own, |stage| from[stage], |stage| stage == 0);
        assert_eq!(wrong[1..], [need(20.0, 0.0); 4]);
        let distances: Vec<f64> = all.iter().map(|need| need.distance).collect();
        assert_eq!(distances, [20.0, 21.0, 20.0, 23.0, 24.0]);
        // 4 takes from 1 and 3: it comes on top of the larger, whichever is named first.
        for both in [[1, 3], [3, 1]] {
            let sources = |stage| {
                if stage == 4 {
                    both.to_vec()
                } else {
                    Vec::new()
                }
            };
            for (of_3, of_4) in [(3.0, 7.0), (0.5, 5.0)] {
                let mut own = own;
                own[3] = Some(need(of_3, 0.5));
                let (all, _) = add_up(&own, sources, |_| false);
                assert_eq!(all[4].distance, of_4);
            }
        }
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
