//! The removal of points (DM-10): a stage marks them, and the columns are
//! compacted when it returns.
//!
//! The points that stay keep their order. The work is cut into blocks of a
//! fixed number of points, whose places in the result are known before any is
//! copied, so that the result is the same for any number of threads.

use lasrust_core::flags::REMOVED;
use lasrust_core::{Column, Error, PointCloud, Values};
use rayon::prelude::*;

use crate::filter::StageFilter;
use crate::mask::Mask;

/// The points of a block of work. The unit tests take smaller ones, so that
/// clouds of several blocks cost them little.
pub(crate) const WORK: usize = if cfg!(test) { 1 << 12 } else { 1 << 16 };

/// Marks the points that `filter` matches, every point when it has no
/// condition: the stage `filter`, lasR's `delete_points` (EN-29).
/// [`compact`] then removes them.
pub fn delete_points(cloud: &mut PointCloud, filter: &StageFilter) {
    let mask = filter.evaluate(cloud);
    mark_removed(cloud, &mask);
}

/// Marks the points of `mask` as removed (DM-10).
///
/// # Panics
///
/// When the mask is not of as many points as the cloud.
pub fn mark_removed(cloud: &mut PointCloud, mask: &Mask) {
    assert_eq!(mask.len(), cloud.len(), "the mask of another cloud");
    let flags = cloud.flags_mut();
    mask.iter().for_each(|point| flags[point] |= REMOVED);
}

/// Removes the points that are marked, and returns their number. Beside the
/// cloud it needs the memory of one column at a time, and none when no point is
/// marked; what is left takes the memory of the points that stay.
///
/// # Errors
///
/// None that a cloud can give: those of [`PointCloud::replace_columns`].
pub fn compact(cloud: &mut PointCloud) -> Result<usize, Error> {
    let kept: Vec<usize> = cloud
        .flags()
        .par_chunks(WORK)
        .map(|block| block.iter().filter(|&&flags| flags & REMOVED == 0).count())
        .collect();
    let left = kept.iter().sum::<usize>();
    let removed = cloud.len() - left;
    if removed == 0 {
        return Ok(0);
    }
    let marks = cloud.flags().to_vec();
    let mut places = cloud.take_source_places();
    if let Some(places) = &mut places {
        places.retain(&marks);
    }
    let owners = cloud.take_owners().map(|owners| {
        let stay = owners.iter().zip(&marks);
        let stay = stay.filter(|&(_, flags)| flags & REMOVED == 0);
        let mut kept = Vec::with_capacity(left);
        kept.extend(stay.map(|(&owner, _)| owner));
        kept
    });
    let marks = Marks {
        flags: &marks,
        kept: &kept,
        left,
    };
    cloud.replace_columns(marks.gather(marks.flags, 1), |column| marks.column(&column))?;
    cloud.set_source_places(places);
    cloud.set_owners(owners);
    Ok(removed)
}

/// The points of `mask`, in their order, as a cloud of their own: for points that
/// others still need, before their sources' places and their owners are kept
/// ([`PointCloud::source_places`], [`PointCloud::owners`]). [`compact`] takes less memory where nobody does.
///
/// # Errors
///
/// None that a cloud can give: those of [`PointCloud::from_columns`].
///
/// # Panics
///
/// When the mask is not of as many points as the cloud.
pub fn picked(cloud: &PointCloud, mask: &Mask) -> Result<PointCloud, Error> {
    assert_eq!(mask.len(), cloud.len(), "the mask of another cloud");
    debug_assert!(cloud.source_places().is_none(), "places that would be lost");
    debug_assert!(cloud.owners().is_none(), "owners that would be lost");
    fn pick<T: Copy>(values: &[T], mask: &Mask, count: usize) -> Vec<T> {
        let mut out = Vec::with_capacity(count);
        out.extend(mask.iter().map(|point| values[point]));
        out
    }
    let n = mask.count();
    let column = |column: &Column| -> Result<Column, Error> {
        Ok(match column.values() {
            Values::U8(v) => pick(v, mask, n).into(),
            Values::I8(v) => pick(v, mask, n).into(),
            Values::U16(v) => pick(v, mask, n).into(),
            Values::I16(v) => pick(v, mask, n).into(),
            Values::U32(v) => pick(v, mask, n).into(),
            Values::I32(v) => pick(v, mask, n).into(),
            Values::U64(v) => pick(v, mask, n).into(),
            Values::I64(v) => pick(v, mask, n).into(),
            Values::F32(v) => pick(v, mask, n).into(),
            Values::F64(v) => pick(v, mask, n).into(),
            Values::Bytes { width, data } => {
                let size = usize::from(width.get());
                let mut out = Vec::with_capacity(n * size);
                for point in mask.iter() {
                    out.extend_from_slice(&data[point * size..][..size]);
                }
                Column::from_bytes(width, out)?
            }
        })
    };
    let columns = cloud.columns().iter().map(column);
    let columns = columns.collect::<Result<Vec<_>, _>>()?;
    let flags = pick(cloud.flags(), mask, n);
    let mut out = PointCloud::from_columns(cloud.schema().clone(), columns, flags)?;
    out.set_crs(cloud.crs().cloned());
    *out.header_mut() = cloud.header().clone();
    Ok(out)
}

struct Marks<'a> {
    flags: &'a [u8],
    /// The points that stay of each block.
    kept: &'a [usize],
    /// Their sum.
    left: usize,
}

impl Marks<'_> {
    /// The values of the points that stay.
    fn column(&self, column: &Column) -> Column {
        match column.values() {
            Values::U8(v) => self.gather(v, 1).into(),
            Values::I8(v) => self.gather(v, 1).into(),
            Values::U16(v) => self.gather(v, 1).into(),
            Values::I16(v) => self.gather(v, 1).into(),
            Values::U32(v) => self.gather(v, 1).into(),
            Values::I32(v) => self.gather(v, 1).into(),
            Values::U64(v) => self.gather(v, 1).into(),
            Values::I64(v) => self.gather(v, 1).into(),
            Values::F32(v) => self.gather(v, 1).into(),
            Values::F64(v) => self.gather(v, 1).into(),
            Values::Bytes { width, data } => {
                let data = self.gather(data, usize::from(width.get()));
                // `gather` gives whole values.
                Column::from_bytes(width, data).unwrap_or_else(|e| unreachable!("{e}"))
            }
        }
    }

    /// Of `values`, `width` of them a point, those of the points that stay.
    fn gather<T>(&self, values: &[T], width: usize) -> Vec<T>
    where
        T: Copy + Default + Send + Sync,
    {
        let mut out = vec![T::default(); self.left * width];
        let mut blocks = Vec::with_capacity(self.kept.len());
        let mut rest = out.as_mut_slice();
        let points = self.flags.chunks(WORK).zip(values.chunks(WORK * width));
        for ((flags, values), kept) in points.zip(self.kept) {
            let (out, after) = rest.split_at_mut(kept * width);
            rest = after;
            blocks.push((flags, values, out));
        }
        blocks.into_par_iter().for_each(|(flags, values, out)| {
            if width == 1 {
                let points = flags.iter().zip(values);
                let kept = points.filter(|(flags, _)| *flags & REMOVED == 0);
                for (out, (_, value)) in out.iter_mut().zip(kept) {
                    *out = *value;
                }
            } else {
                let points = flags.iter().zip(values.chunks_exact(width));
                let kept = points.filter(|(flags, _)| *flags & REMOVED == 0);
                for (out, (_, value)) in out.chunks_exact_mut(width).zip(kept) {
                    out.copy_from_slice(value);
                }
            }
        });
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use lasrust_core::attribute::{Attribute, Scaling, StorageType};
    use lasrust_core::flags::{BUFFERED, Flag};
    use lasrust_core::{Crs, Schema, SourcePlaces};
    use std::num::NonZeroU16;

    /// A cloud with a column of every storage type, whose values tell the
    /// points apart.
    pub(crate) fn cloud(n: usize) -> PointCloud {
        let mut schema = Schema::new(Scaling::IDENTITY, Scaling::IDENTITY, Scaling::IDENTITY);
        let width = NonZeroU16::new(3).unwrap();
        for storage in [
            StorageType::U8,
            StorageType::I8,
            StorageType::U16,
            StorageType::I16,
            StorageType::U32,
            StorageType::I32,
            StorageType::U64,
            StorageType::I64,
            StorageType::F32,
            StorageType::F64,
            StorageType::Bytes(width),
        ] {
            let name = format!("{storage:?}");
            let attribute = Attribute::new(name, storage, Scaling::IDENTITY, "");
            schema.push(attribute).unwrap();
        }
        schema.add_flag(Flag::Withheld).unwrap();
        macro_rules! column {
            ($t:ty) => {
                (0..n).map(|i| i as $t).collect::<Vec<$t>>().into()
            };
        }
        let bytes = (0..n).flat_map(|i| (i as u32).to_le_bytes()[..3].to_vec());
        let columns = vec![
            column!(i32),
            column!(i32),
            column!(i32),
            column!(u8),
            column!(i8),
            column!(u16),
            column!(i16),
            column!(u32),
            column!(i32),
            column!(u64),
            column!(i64),
            column!(f32),
            column!(f64),
            Column::from_bytes(width, bytes.collect()).unwrap(),
        ];
        let flags = (0..n).map(|i| [0, BUFFERED, Flag::Withheld.mask()][i % 3]);
        let mut cloud = PointCloud::from_columns(schema, columns, flags.collect()).unwrap();
        cloud.set_crs(Some(Crs::from_codes(Some(26917), None)));
        cloud.header_mut().file_source_id = 3;
        cloud
    }

    /// The points `stay` of a cloud, one by one.
    pub(crate) fn picked(cloud: &PointCloud, stay: &[usize]) -> PointCloud {
        let mut out = cloud.clone();
        let flags = stay.iter().map(|&i| cloud.flags()[i]).collect();
        let pick = |column: Column| -> Column {
            macro_rules! pick {
                ($($variant:ident),*) => {
                    match column.values() {
                        $(Values::$variant(v) => {
                            stay.iter().map(|&i| v[i]).collect::<Vec<_>>().into()
                        })*
                        Values::Bytes { width, data } => {
                            let w = usize::from(width.get());
                            let of = |&i: &usize| data[i * w..][..w].to_vec();
                            Column::from_bytes(width, stay.iter().flat_map(of).collect()).unwrap()
                        }
                    }
                };
            }
            pick!(U8, I8, U16, I16, U32, I32, U64, I64, F32, F64)
        };
        out.replace_columns(flags, pick).unwrap();
        out
    }

    #[test]
    fn points_are_picked_for_another() {
        let cloud = cloud(100);
        for every in [1, 7, 200] {
            let mask = Mask::from_fn(cloud.len(), |i| i % every == every / 2);
            let stay: Vec<usize> = mask.iter().collect();
            assert!(super::picked(&cloud, &mask).unwrap() == picked(&cloud, &stay));
        }
    }

    #[test]
    fn the_places_of_the_sources_go_with_their_points() {
        let mut cloud = cloud(5);
        let numbers = Scaling::new(0.5, 0.0).unwrap();
        let places = |x: Vec<i32>| Some(SourcePlaces::new(x.clone(), x, [numbers; 2]));
        cloud.set_source_places(places((0..5).collect()));
        mark_removed(&mut cloud, &Mask::from_fn(5, |i| i % 2 == 0));
        assert_eq!(compact(&mut cloud), Ok(3));
        assert_eq!(cloud.source_places(), places(vec![1, 3]).as_ref());
    }

    #[test]
    fn the_points_that_stay_keep_their_order_for_any_number_of_threads() {
        let lengths = [0, 1, 7, WORK - 1, WORK, WORK + 1, 3 * WORK + 5];
        let goes: [fn(usize) -> bool; 6] = [
            |_| true,
            |_| false,
            |i| i % 7 == 3,
            |i| i % 7 != 3,
            // Whole blocks go, and whole blocks stay.
            |i| (i / WORK).is_multiple_of(2),
            |i| i == 0,
        ];
        let pools = [1, 2, 8].map(|threads| {
            let pool = rayon::ThreadPoolBuilder::new().num_threads(threads);
            pool.build().unwrap()
        });
        for n in lengths {
            for goes in goes {
                let stay: Vec<usize> = (0..n).filter(|&i| !goes(i)).collect();
                let expected = picked(&cloud(n), &stay);
                for pool in &pools {
                    let mut found = cloud(n);
                    mark_removed(&mut found, &Mask::from_fn(n, goes));
                    let removed = pool.install(|| compact(&mut found));
                    assert_eq!(removed, Ok(n - stay.len()));
                    assert!(
                        found == expected,
                        "{n} points, {} threads",
                        pool.current_num_threads()
                    );
                }
            }
        }
    }

    /// EN-29: those that match go; all without a condition.
    #[test]
    fn the_stage_filter_deletes_what_matches() {
        let run = |conditions: &[&str]| {
            let mut cloud = cloud(10);
            delete_points(&mut cloud, &StageFilter::parse(conditions).unwrap());
            compact(&mut cloud).unwrap();
            cloud
        };
        assert_eq!(run(&["Z > 2", "Z < 9"]).z(), [0, 1, 2, 9]);
        assert!(run(&[]).is_empty());
        // An attribute that is not there is 0 (DM-6).
        assert!(run(&["foo == 0"]).is_empty());
        assert_eq!(run(&["foo > 0"]).len(), 10);
        // What was marked before goes too.
        let mut cloud = cloud(4);
        mark_removed(&mut cloud, &Mask::from_fn(4, |i| i == 0));
        delete_points(&mut cloud, &StageFilter::parse(&["Z == 3"]).unwrap());
        assert_eq!(compact(&mut cloud), Ok(2));
        assert_eq!(cloud.z(), [1, 2]);
        assert!(cloud.flags().iter().all(|flags| flags & REMOVED == 0));
        assert_eq!(compact(&mut cloud), Ok(0));
    }
}
