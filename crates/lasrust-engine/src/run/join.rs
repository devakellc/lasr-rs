//! The points of the units of a loaded chunk as one cloud, in their order
//! (EN-26).

use lasrust_core::{Column, Error, Owner, PointCloud, Schema, SourcePlaces};
use rayon::prelude::*;

/// The points from which on the parts that wait are put behind the others: some 20 MiB.
const MANY: usize = 1 << 20;

/// The points of a chunk that have come so far.
///
/// The parts go as others come, and their memory serves the next ones. If all were kept
/// until the last is there, the allocator of the system would hold what they took beside
/// the chunk that is made of them, up to half of its estimate (EN-22).
pub(super) struct Joined {
    /// The points for which there is room from the start.
    room: usize,
    all: Option<Growing>,
    /// The parts that came since.
    waiting: Vec<PointCloud>,
    points: usize,
}

struct Growing {
    schema: Schema,
    columns: Vec<Column>,
    flags: Vec<u8>,
    places: Option<SourcePlaces>,
    owners: Option<Vec<Owner>>,
}

impl Joined {
    /// No points yet, of some `room` that are expected.
    pub(super) fn new(room: f64) -> Self {
        Self {
            // Saturates.
            room: room as usize,
            all: None,
            waiting: Vec::new(),
            points: 0,
        }
    }

    /// Takes the points of the next part, which have the schema of those before. Tells
    /// whether so many wait that they are to be [gathered](Self::gather).
    pub(super) fn push(&mut self, part: PointCloud) -> bool {
        // An empty one may hold what its points took.
        if !part.is_empty() {
            self.points += part.len();
            self.waiting.push(part);
        }
        self.points >= MANY
    }

    /// Puts the points that wait behind the others, on the threads of the pool that it is
    /// called on. Beside them it takes no more than has come: the parts of a column go
    /// once they are copied.
    pub(super) fn gather(&mut self) {
        let mut parts = std::mem::take(&mut self.waiting).into_iter();
        self.points = 0;
        let all = match &mut self.all {
            Some(all) => all,
            none => {
                let Some(first) = parts.next() else { return };
                let first = first.into_parts();
                let room = self.room.saturating_sub(first.flags.len());
                let all = none.insert(Growing {
                    schema: first.schema,
                    columns: first.columns,
                    flags: first.flags,
                    places: first.places,
                    owners: first.owners,
                });
                // Memory that is asked for and not written takes none.
                all.columns.iter_mut().for_each(|c| c.reserve(room));
                let _ = all.flags.try_reserve_exact(room);
                if let Some(places) = &mut all.places {
                    places.reserve(room);
                }
                if let Some(owners) = &mut all.owners {
                    let _ = owners.try_reserve_exact(room);
                }
                all
            }
        };
        // Of each column its parts.
        let mut of_columns: Vec<Vec<Column>> = all.columns.iter().map(|_| Vec::new()).collect();
        let (mut flags, mut places, mut owners) = (Vec::new(), Vec::new(), Vec::new());
        for part in parts {
            let part = part.into_parts();
            for (parts, column) in of_columns.iter_mut().zip(part.columns) {
                parts.push(column);
            }
            flags.push(part.flags);
            places.push(part.places);
            owners.push(part.owners);
        }
        let columns = all.columns.par_iter_mut().zip(of_columns);
        columns.for_each(|(column, parts)| {
            for part in parts {
                // One of another type is left out, and the cloud then refuses the column.
                column.append(&part);
            }
        });
        flags
            .iter()
            .for_each(|part| all.flags.extend_from_slice(part));
        for part in places {
            // All of a chunk have them or none.
            match (&mut all.places, part) {
                (Some(places), Some(part)) => places.append(&part),
                (places, _) => *places = None,
            }
        }
        for part in owners {
            match (&mut all.owners, part) {
                (Some(owners), Some(part)) => owners.extend_from_slice(&part),
                (owners, _) => *owners = None,
            }
        }
    }

    /// All points, one part after the other, with the attributes that the stages which
    /// lead left; `None` without any. On the pool, as [`gather`](Self::gather).
    pub(super) fn into_cloud(mut self) -> Result<Option<PointCloud>, Error> {
        if self.all.is_none() && self.waiting.len() < 2 {
            return Ok(self.waiting.pop());
        }
        if self.all.is_none() {
            self.room = self.points;
        }
        self.gather();
        let Some(mut all) = self.all else {
            return Ok(None);
        };
        all.columns.iter_mut().for_each(Column::shrink_to_fit);
        all.flags.shrink_to_fit();
        if let Some(places) = &mut all.places {
            places.shrink_to_fit();
        }
        if let Some(owners) = &mut all.owners {
            owners.shrink_to_fit();
        }
        let mut cloud = PointCloud::from_columns(all.schema, all.columns, all.flags)?;
        cloud.set_source_places(all.places);
        cloud.set_owners(all.owners);
        Ok(Some(cloud))
    }
}

#[cfg(test)]
mod tests {
    use lasrust_core::attribute::canonical;
    use lasrust_core::{Scaling, Whose, flags};

    use super::*;

    /// Points with these numbers in all that they have.
    fn part(numbers: std::ops::Range<usize>) -> PointCloud {
        let one = Scaling::IDENTITY;
        let mut schema = Schema::new(one, one, one);
        schema.push(canonical::CLASSIFICATION).unwrap();
        let of = |times: i32| -> Vec<i32> {
            let numbers = numbers.clone();
            numbers.map(|v| v as i32 * times).collect()
        };
        let small = |most: usize| -> Vec<u8> {
            let numbers = numbers.clone();
            numbers.map(|v| (v % most) as u8).collect()
        };
        let columns = vec![of(1).into(), of(2).into(), of(3).into(), small(251).into()];
        let marks = small(2).iter().map(|v| v * flags::BUFFERED).collect();
        let mut cloud = PointCloud::from_columns(schema, columns, marks).unwrap();
        cloud.set_source_places(Some(SourcePlaces::new(of(4), of(5), [one; 2])));
        let whose = [Whose::Nobody, Whose::Later, Whose::Own, Whose::Earlier];
        let owners = numbers.map(|v| Owner::new(whose[v % 4], whose[v / 4 % 4]));
        cloud.set_owners(Some(owners.collect()));
        cloud
    }

    /// Whatever number of points was expected, also one that no system has room for, and
    /// whenever they are gathered.
    #[test]
    fn parts_come_one_after_the_other() {
        let all = part(0..60);
        for room in [0.0, 30.0, 1e6, 1e30, f64::INFINITY] {
            for every in [1, 2, 3, 100] {
                let mut joined = Joined::new(room);
                let parts = [0..0, 0..2, 2..2, 2..3, 3..40, 40..41, 41..60];
                for (at, range) in parts.into_iter().enumerate() {
                    assert!(!joined.push(part(range)));
                    if at % every == 0 {
                        joined.gather();
                    }
                }
                assert!(joined.into_cloud().unwrap().unwrap() == all);
            }
        }
    }

    /// Many points do not wait.
    #[test]
    fn many_points_are_to_be_gathered() {
        let half = PointCloud::new(part(0..0).schema().clone(), MANY / 2);
        let mut joined = Joined::new(0.0);
        for _ in 0..2 {
            assert!(!joined.push(half.clone()));
            assert!(joined.push(half.clone()));
            joined.gather();
            assert!(joined.waiting.is_empty());
        }
        assert_eq!(joined.into_cloud().unwrap().unwrap().len(), 2 * MANY);
    }

    /// A part without points may still hold the memory that these took: it is not kept.
    #[test]
    fn an_empty_part_is_not_kept() {
        let mut joined = Joined::new(10.0);
        assert!(!joined.push(part(3..3)));
        assert!(joined.waiting.is_empty());
        joined.gather();
        assert!(joined.into_cloud().unwrap().is_none());
    }
}
